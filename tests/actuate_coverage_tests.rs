//! src/executor/actuate.rs 覆盖率驱动测试
//!
//! actuate 模块是私有 mod，ActionType 和所有 execute_* 方法都通过
//! `PksDb::execute(DsqpRequest{operation: Actuate, ...})` 间接覆盖。
//!
//! 覆盖要点：
//! - ActionType::from_str 的 4 分支（webhook/notify/script/默认 trigger）
//! - validate_actuate_target 的 3 错误路径（空/非法字符/路径遍历）+ 成功
//! - execute_trigger 成功路径（写入 trigger_log）
//! - execute_notify 合法/非法渠道
//! - execute_script 合法/非法字符/危险脚本名
//! - execute_webhook 错误路径（非 http URL）

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::{Value, json};

// =========================================================================
// 辅助函数
// =========================================================================

/// 创建内存数据库并预注册 actuate 相关表。
///
/// dispatch 链顺序：validate → verify_entity_table → check_dangerous_confirm → route。
/// Actuate 是危险操作需要 confirm="yes"；table="actuate" 需在 entity_graph 注册。
/// execute_trigger/notify/script 分别写入 trigger_log/notification_log/script_log。
fn setup_db() -> PksDb {
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    for table in ["actuate", "trigger_log", "notification_log", "script_log"] {
        let entity = EntityDef {
            table_name: table.to_string(),
            fields: vec![FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        db.create_table(entity).expect("创建 actuate 内部表失败");
    }
    db
}

/// 构造已确认的 Actuate 请求
fn actuate_req(action_type: &str, target: &str, payload: Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "actuate".into(),
        confirm: Some("yes".into()),
        data: json!({
            "action_type": action_type,
            "target": target,
            "payload": payload,
        }),
        ..Default::default()
    }
}

/// 构造无 action_type 的 Actuate 请求（测试默认值）
fn actuate_req_default_action(target: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "actuate".into(),
        confirm: Some("yes".into()),
        data: json!({"target": target}),
        ..Default::default()
    }
}

/// 构造无 target 的 Actuate 请求
fn actuate_req_no_target(action_type: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "actuate".into(),
        confirm: Some("yes".into()),
        data: json!({"action_type": action_type}),
        ..Default::default()
    }
}

// =========================================================================
// validate_actuate_target — 错误路径
// =========================================================================

/// 缺少 target 字段应返回 ValidationError。
#[test]
fn execute_actuate_missing_target_returns_error() {
    // Arrange
    let db = setup_db();
    let req = actuate_req_no_target("trigger");

    // Act
    let result = db.execute(&req);

    // Assert
    assert!(result.is_err(), "缺少 target 应返回错误");
}

/// target 为空字符串应返回 ValidationError。
#[test]
fn execute_actuate_empty_target_returns_error() {
    // Arrange
    let db = setup_db();
    let req = actuate_req("trigger", "", json!({}));

    // Act
    let result = db.execute(&req);

    // Assert
    assert!(result.is_err(), "空 target 应返回错误");
}

/// target 含 shell 元字符 `;` 应被拒绝。
#[test]
fn execute_actuate_target_with_semicolon_rejected() {
    // Arrange
    let db = setup_db();
    let req = actuate_req("trigger", "safe;rm -rf /", json!({}));

    // Act
    let result = db.execute(&req);

    // Assert
    assert!(result.is_err(), "含分号的 target 应被安全校验拒绝",);
}

/// target 含路径遍历 `..` 应被拒绝。
#[test]
fn execute_actuate_target_with_path_traversal_rejected() {
    // Arrange
    let db = setup_db();
    let req = actuate_req("trigger", "../../../etc/passwd", json!({}));

    // Act
    let result = db.execute(&req);

    // Assert
    assert!(result.is_err(), "含路径遍历的 target 应被安全校验拒绝",);
}

// =========================================================================
// ActionType::from_str — 通过 action_type 路由覆盖 4 分支
// =========================================================================

/// action_type=trigger 应成功执行并写入 trigger_log。
#[test]
fn execute_actuate_trigger_succeeds() {
    // Arrange
    let db = setup_db();
    let req = actuate_req("trigger", "on_login", json!({"user": "alice"}));

    // Act
    let resp = db.execute(&req).expect("trigger 执行失败");

    // Assert
    assert_eq!(resp.status, "success", "trigger 应返回 success");
    assert_eq!(resp.operation, "actuate");
}

/// 不指定 action_type 时默认为 trigger。
#[test]
fn execute_actuate_defaults_to_trigger() {
    // Arrange
    let db = setup_db();
    let req = actuate_req_default_action("startup_hook");

    // Act
    let resp = db.execute(&req).expect("默认 trigger 执行失败");

    // Assert — action_type 在响应中应为 "trigger"（默认值）
    assert_eq!(resp.status, "success");
    let result_obj = &resp.data[0];
    assert_eq!(result_obj["action_type"], json!("trigger"));
}

/// action_type=notify + 合法渠道 email 应成功。
#[test]
fn execute_actuate_notify_valid_channel_succeeds() {
    // Arrange
    let db = setup_db();
    let req = actuate_req(
        "notify",
        "email",
        json!({"message": "hello", "recipient": "alice@example.com"}),
    );

    // Act
    let resp = db.execute(&req).expect("notify 执行失败");

    // Assert
    assert_eq!(resp.status, "success");
}

/// action_type=notify + 非法渠道应返回错误。
#[test]
fn execute_actuate_notify_invalid_channel_returns_error() {
    // Arrange
    let db = setup_db();
    let req = actuate_req("notify", "fax", json!({}));

    // Act
    let result = db.execute(&req);

    // Assert
    assert!(result.is_err(), "不支持的通知渠道 fax 应返回错误",);
}

/// action_type=script + 合法脚本名应成功（SANDBOX 为空时跳过权限检查）。
#[test]
fn execute_actuate_script_valid_name_succeeds() {
    // Arrange
    let db = setup_db();
    let req = actuate_req("script", "cleanup_cache", json!({"ttl": 3600}));

    // Act
    let resp = db.execute(&req).expect("script 执行失败");

    // Assert
    assert_eq!(resp.status, "success");
}

/// action_type=script + 含特殊字符的名称应被拒绝。
#[test]
fn execute_actuate_script_special_chars_rejected() {
    // Arrange
    let db = setup_db();
    let req = actuate_req("script", "script.name", json!({}));

    // Act — `.` 不在白名单 [a-zA-Z0-9_-] 中
    let result = db.execute(&req);

    // Assert
    assert!(result.is_err(), "含点号的脚本名应被拒绝");
}

/// action_type=script + 危险脚本名 rm 应被拒绝。
#[test]
fn execute_actuate_script_dangerous_name_rejected() {
    // Arrange
    let db = setup_db();
    let req = actuate_req("script", "rm", json!({}));

    // Act
    let result = db.execute(&req);

    // Assert
    assert!(result.is_err(), "危险脚本名 rm 应被拒绝",);
}

/// action_type=webhook + 非 http URL 应返回 ValidationError。
#[test]
fn execute_actuate_webhook_invalid_protocol_rejected() {
    // Arrange
    let db = setup_db();
    let req = actuate_req("webhook", "ftp://example.com/hook", json!({}));

    // Act
    let result = db.execute(&req);

    // Assert — 非 http/https URL 应被拒绝
    assert!(result.is_err(), "非 HTTP(S) 的 webhook URL 应返回错误",);
}

// =========================================================================
// ActionType::from_str 大小写不敏感
// =========================================================================

/// action_type 大写 "WEBHOOK" 应被识别为 webhook 类型。
#[test]
fn execute_actuate_action_type_case_insensitive() {
    // Arrange
    let db = setup_db();
    let req = actuate_req("WEBHOOK", "not-a-url", json!({}));

    // Act
    let result = db.execute(&req);

    // Assert — 大写 WEBHOOK 应路由到 webhook 分支（因 URL 无效而报错）
    assert!(
        result.is_err(),
        "大写 WEBHOOK 应路由到 webhook 并因无效 URL 报错",
    );
}

// =========================================================================
// execute_trigger 非空名称成功路径
// =========================================================================

/// trigger 类型 target 合法时，响应应包含 trigger 相关字段。
#[test]
fn execute_actuate_trigger_non_empty_name_succeeds() {
    // Arrange
    let db = setup_db();
    let req = actuate_req("trigger", "post_update", json!({"id": 42}));

    // Act
    let resp = db.execute(&req).expect("trigger 执行失败");

    // Assert — 响应应包含 trigger 相关字段
    assert_eq!(resp.status, "success");
    let result_val = &resp.data[0]["result"];
    assert_eq!(result_val["status"], json!("fired"));
    assert_eq!(result_val["trigger"], json!("post_update"));
}
