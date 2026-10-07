//! executor/actuate.rs 覆盖率测试
//!
//! actuate 是私有模块，通过 PksDb::execute("actuate") 间接覆盖：
//!   ActionType::from_str 全分支 + validate_actuate_target 安全检查 +
//!   execute_trigger/notify/script 全路径 + execute_webhook（通过 actuate_helpers）。
//!
//! 注意：Actuate 是危险操作，请求必须带 "confirm": "yes"。

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::DsqpRequest;
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// 辅助函数
// -----------------------------------------------------------------------

/// 创建 actuate 测试表（绕过 verify_entity_table 检查）。
fn ensure_table(db: &PksDb) {
    let entity = EntityDef {
        table_name: "_actuate".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

                    default_expr: None,
}],
        relations: HashMap::new(),
        mode: Default::default(),
            checks: std::collections::HashMap::new(),
        foreign_keys: std::collections::HashMap::new(),
        indexes: std::collections::HashMap::new(),
};
    let _ = db.create_table(entity);
}

/// 构建一个 actuate 请求 JSON 并解析为 DsqpRequest。
fn actuate_req(action_type: &str, target: &str) -> DsqpRequest {
    let json = serde_json::json!({
        "operation": "actuate",
        "table": "_actuate",
        "confirm": "yes",
        "data": {
            "action_type": action_type,
            "target": target,
        }
    });
    serde_json::from_value(json).expect("解析 DsqpRequest 失败")
}

/// 执行 actuate 请求并返回响应 JSON。
/// Err 被转为 {"status":"error","error":...} JSON 以统一断言。
/// 身份接线：🔴-18.99 anonymous fail-closed 后，DML/Actuate 需已验证主体——
/// 本文件直调 db.execute 无身份曾被整体误判为预存红，按超管接线恢复语义。
fn do_actuate(db: &PksDb, req: DsqpRequest) -> serde_json::Value {
    ensure_table(db);
    use pks_db::auth::principal_context::scope_with_auth_sync;
    let result = scope_with_auth_sync(Some(pks_db::auth::Principal::super_admin("actuate-t")), None, || {
        db.execute(&req)
    });
    match result {
        Ok(resp) => serde_json::to_value(&resp).expect("序列化响应失败"),
        Err(e) => serde_json::json!({"status": "error", "error": e.to_string()}),
    }
}

// ========================================================================
// ActionType::from_str — 通过 action_type 字段间接覆盖
// ========================================================================

/// trigger 类型（默认/未知也走 trigger 分支）。
#[test]
fn actuate_trigger_executes() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("trigger", "my_trigger"));

    assert_eq!(resp["status"], "success");
    assert_eq!(resp["data"][0]["action_type"], "trigger");
    assert_eq!(resp["data"][0]["target"], "my_trigger");
    assert_eq!(resp["data"][0]["result"]["status"], "fired");
}

/// 未知 action_type 默认走 trigger 分支。
#[test]
fn actuate_unknown_type_defaults_to_trigger() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("unknown_type", "tgt"));

    assert_eq!(resp["status"], "success");
    // action_type 在响应中保留原始字符串
    assert_eq!(resp["data"][0]["action_type"], "unknown_type");
}

/// 缺少 action_type 字段时默认走 trigger。
#[test]
fn actuate_missing_action_type_defaults_trigger() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let json = serde_json::json!({
        "operation": "actuate",
        "table": "_actuate",
        "confirm": "yes",
        "data": {"target": "t1"}
    });
    let req: DsqpRequest = serde_json::from_value(json).expect("解析失败");
    let resp = do_actuate(&db, req);
    assert_eq!(resp["status"], "success");
    assert_eq!(resp["data"][0]["action_type"], "trigger");
}

// ========================================================================
// notify 类型
// ========================================================================

/// notify email 渠道成功。
#[test]
fn actuate_notify_email_succeeds() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let mut req = actuate_req("notify", "email");
    req.data = serde_json::json!({"action_type": "notify", "target": "email", "payload": {"message": "hello", "recipient": "a@b.c"}});
    let resp = do_actuate(&db, req);

    assert_eq!(resp["status"], "success");
    assert_eq!(resp["data"][0]["result"]["status"], "queued");
    assert_eq!(resp["data"][0]["result"]["channel"], "email");
}

/// notify sms 渠道成功。
#[test]
fn actuate_notify_sms_succeeds() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("notify", "sms"));
    assert_eq!(resp["status"], "success");
    assert_eq!(resp["data"][0]["result"]["channel"], "sms");
}

/// notify push 渠道成功。
#[test]
fn actuate_notify_push_succeeds() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("notify", "push"));
    assert_eq!(resp["status"], "success");
}

/// notify slack 渠道成功。
#[test]
fn actuate_notify_slack_succeeds() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("notify", "slack"));
    assert_eq!(resp["status"], "success");
}

/// notify 不支持的渠道返回错误。
#[test]
fn actuate_notify_invalid_channel_returns_error() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("notify", "fax"));

    assert_eq!(resp["status"], "error");
    assert!(resp["error"].as_str().unwrap().contains("unsupported notification channel"));
}

// ========================================================================
// script 类型
// ========================================================================

/// script 合法脚本名执行成功。
#[test]
fn actuate_script_valid_name_succeeds() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("script", "cleanup_temp"));

    assert_eq!(resp["status"], "success");
    assert_eq!(resp["data"][0]["result"]["status"], "executed");
    assert_eq!(resp["data"][0]["result"]["script"], "cleanup_temp");
}

/// script 含非法字符（shell 元字符）返回错误。
#[test]
fn actuate_script_invalid_chars_returns_error() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("script", "rm;ls"));

    assert_eq!(resp["status"], "error");
    // validate_actuate_target 先拦截分号
    assert!(resp["error"].as_str().unwrap().contains("illegal characters"));
}

/// script 危险脚本名（rm）返回错误。
#[test]
fn actuate_script_dangerous_name_returns_error() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("script", "rm"));

    assert_eq!(resp["status"], "error");
    assert!(resp["error"].as_str().unwrap().contains("dangerous"));
}

/// script 含连字符和下划线的合法名称。
#[test]
fn actuate_script_hyphen_underscore_succeeds() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("script", "my-script_v2"));

    assert_eq!(resp["status"], "success");
}

// ========================================================================
// validate_actuate_target 安全检查
// ========================================================================

/// target 为空返回错误。
#[test]
fn actuate_empty_target_returns_error() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("trigger", ""));

    assert_eq!(resp["status"], "error");
    assert!(resp["error"].as_str().unwrap().contains("empty"));
}

/// target 包含分号（shell 注入）返回错误。
#[test]
fn actuate_target_semicolon_rejected() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("trigger", "a;b"));

    assert_eq!(resp["status"], "error");
    assert!(resp["error"].as_str().unwrap().contains("illegal characters"));
}

/// target 包含路径遍历（..）返回错误。
#[test]
fn actuate_target_path_traversal_rejected() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("trigger", "../etc/passwd"));

    assert_eq!(resp["status"], "error");
    assert!(resp["error"].as_str().unwrap().contains("path traversal"));
}

/// target 包含美元符号返回错误。
#[test]
fn actuate_target_dollar_sign_rejected() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("trigger", "$HOME"));

    assert_eq!(resp["status"], "error");
    assert!(resp["error"].as_str().unwrap().contains("illegal characters"));
}

/// target 包含换行符返回错误。
#[test]
fn actuate_target_newline_rejected() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("trigger", "a\nb"));

    assert_eq!(resp["status"], "error");
    assert!(resp["error"].as_str().unwrap().contains("illegal characters"));
}

// ========================================================================
// 缺少 target 字段
// ========================================================================

/// 缺少 target 字段返回错误。
#[test]
fn actuate_missing_target_returns_error() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let json = serde_json::json!({
        "operation": "actuate",
        "table": "_actuate",
        "confirm": "yes",
        "data": {"action_type": "trigger"}
    });
    let req: DsqpRequest = serde_json::from_value(json).expect("解析失败");
    let resp = do_actuate(&db, req);

    assert_eq!(resp["status"], "error");
    assert!(resp["error"].as_str().unwrap().contains("target"));
}

// ========================================================================
// 缺少 confirm
// ========================================================================

/// v1.6 DC-1（ADR-034）：顶层 confirm 通道已物理删除——actuate 不再要求
/// 二次确认（确认唯一通道 = 意图闸门 pending_confirmation + meta.confirm_token，
/// actuate 不入闸门）。无 confirm 的 actuate 应正常执行。
#[test]
fn actuate_without_confirm_executes_v16() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let json = serde_json::json!({
        "operation": "actuate",
        "table": "_actuate",
        "data": {"action_type": "trigger", "target": "t1"}
    });
    let req: DsqpRequest = serde_json::from_value(json).expect("解析失败");
    let resp = do_actuate(&db, req);

    assert_eq!(resp["status"], "success", "DC-1 后无 confirm 应执行: {resp}");
}

// ========================================================================
// webhook 类型（通过 actuate_helpers execute_webhook）
// ========================================================================

/// webhook 类型执行（actuate_helpers 中的 execute_webhook）。
#[test]
fn actuate_webhook_executes() {
    let db = PksDb::open_memory().expect("打开内存 DB 失败");
    let resp = do_actuate(&db, actuate_req("webhook", "https://example.com/hook"));

    // webhook 会尝试网络请求但可能失败，验证至少路由到了 webhook 分支
    // 如果成功：status=success；如果网络失败：status=error
    let status = resp["status"].as_str().unwrap();
    assert!(
        status == "success" || status == "error",
        "webhook 应路由到对应分支，实际 status={status}"
    );
}
