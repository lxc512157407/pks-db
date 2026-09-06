//! plan35：DSQP 协议版本协商 e2e（spec §10.3.3）
//!
//! 验收面：①声明支持集内版本 → 放行且响应回显 protocol_version +
//! supported_operations；②声明更高/非法版本 → 拒绝（fail-closed，错误含
//! 支持集）；③未声明 → wire 零变化（响应无版本字段，golden 基线不动）。

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::engine::PksDbBuilder;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;

fn select_req(version: Option<&str>) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "v".into(),
        protocol_version: version.map(String::from),
        ..Default::default()
    }
}

fn setup() -> PksDb {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    // admin 双闸门（plan37）：admin_enabled && super_admin——建表包 super_admin scope
    scope_with_auth_sync(Some(Principal::super_admin("plan35")), None, || {
        let create = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("create_table".into()),
            data: serde_json::json!({
                "table_name": "v",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                ],
            }),
            ..Default::default()
        };
        let resp = db.execute(&create).expect("create_table 应成功");
        assert!(
            resp.error.is_none(),
            "create_table 不应返回错误响应: {:?}",
            resp.error
        );
    });
    db
}

/// 声明初始版本 1.0 → 放行；响应回显服务端当前版本 1.6 + 全操作清单
/// （"加不加删"原则：旧客户端语义仍成立）。清单是 wire 原子操作名
/// （all_operation_names 宏派生）——`query` 是 MCP 路由别名不在清单，
/// 对应 wire 名为 `select`。
#[test]
fn declared_v1_0_passes_and_echoes_negotiated_fields() {
    let db = setup();
    let resp = db.execute(&select_req(Some("1.0"))).expect("1.0 应放行");
    assert_eq!(resp.protocol_version.as_deref(), Some("1.6"));
    let ops = resp.supported_operations.expect("应回显支持操作清单");
    assert!(!ops.is_empty());
    assert!(ops.iter().any(|o| o == "select"), "select 应在清单中");
    assert!(ops.iter().any(|o| o == "insert"), "insert 应在清单中");
}

/// 声明当前版本 1.6 → 放行 + 回显
#[test]
fn declared_current_version_passes() {
    let db = setup();
    let resp = db.execute(&select_req(Some("1.6"))).expect("1.6 应放行");
    assert_eq!(resp.protocol_version.as_deref(), Some("1.6"));
}

/// 未声明 → 放行且响应不含 protocol_version 键（wire 零变化锚点：
/// golden 基线与存量客户端不受影响）
#[test]
fn undeclared_version_keeps_wire_unchanged() {
    let db = setup();
    let resp = db.execute(&select_req(None)).expect("未声明应放行");
    assert!(
        resp.protocol_version.is_none(),
        "未协商响应不得回显 protocol_version"
    );
    assert!(resp.supported_operations.is_none());
    let s = serde_json::to_string(&resp).expect("序列化应成功");
    assert!(
        !s.contains("protocol_version") && !s.contains("supported_operations"),
        "wire 不得出现版本协商键，实际：{s}"
    );
}

/// 声明更高版本 → 拒绝（fail-closed：静默按旧语义解释未知版本 = 静默错误
/// 结果，重于拒绝——$eq 过滤器静默丢失教训的协议面应用）
#[test]
fn declared_future_version_rejected() {
    let db = setup();
    let err = db
        .execute(&select_req(Some("9.9")))
        .expect_err("未来版本应拒绝");
    let msg = err.to_string();
    assert!(msg.contains("1.6"), "错误消息应含当前版本供自愈：{msg}");
}

/// 非法格式（非 semver 数字串）→ 同样拒绝
#[test]
fn declared_malformed_version_rejected() {
    let db = setup();
    assert!(db.execute(&select_req(Some("not-a-version"))).is_err());
}
