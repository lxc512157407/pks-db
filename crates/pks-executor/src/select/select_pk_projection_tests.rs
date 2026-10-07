//! select_pk_projection_tests — plan ② 端到端集成守护。
//!
//! 必须用 PaxBackend（且行旋到冷区）才能真实触发 `get_projected` 的块级窄化
//! override；BitcaskBackend 走 trait 默认方法回退到整行 get，测不到窄化路径。
//!
//! 关键守护：
//! 1. 显式投影 `SELECT id, name` 走窄化，返回行只含投影列（age 不出现）。
//! 2. ★ `SELECT *` 绝不窄化——返回全部 schema 列（plan ② 初版踩中的致命回归：
//!    当初 `can_narrow` 在投影为空时仅凭 PK 过滤列判窄，导致 SELECT * 丢列）。
//! 3. 过滤引用列（非投影）必须纳入所需集，二次过滤才正确（如 `WHERE id=7 AND age=27`
//!    投影只看 id，但 age 仍须物化以便 filter_rows 校验）。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;
use pks_storage::pax_backend::PaxBackend;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

fn users_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "age".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    }
}

/// 返回 (executor, 具体 PaxBackend)——后者用于旋冷区（trait 上没有 rotate 方法）。
fn pax_executor(dir: &Path) -> (DsqpExecutor, Arc<PaxBackend>) {
    let storage = Arc::new(PaxBackend::new_with_wal(dir).expect("new_with_wal"));
    let e = DsqpExecutor::new(Arc::clone(&storage) as Arc<dyn StorageBackend>)
        .with_authorizer(Arc::new(crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        ))));
    e.entity_graph.insert("users".into(), users_entity());
    let _ = storage.create_table(&users_entity());
    // 写 50 行并旋到冷区，使 PK 点查命中冷区窄化路径（key 7 必在冷区）。
    for i in 0..50i64 {
        StorageBackend::insert_binary(
            &*storage,
            "users",
            i,
            &[
                CompactValue::I64(i),
                CompactValue::String(format!("u{i}")),
                CompactValue::I64(20 + i),
            ],
        )
        .unwrap();
    }
    let rotated = storage.rotate_hot_to_cold_force("users").expect("旋转");
    assert!(rotated > 0, "有行可旋到冷区");
    (e, storage)
}

fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
where
    F: FnOnce(&DsqpExecutor) -> T,
{
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || f(e),
    )
}

fn select_req(filters: HashMap<String, Value>, fields: HashMap<String, Vec<String>>) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        via: HashMap::new(),
        data: json!({}),
        filters,
        fields,
        ..Default::default()
    }
}

/// 取首行（PK 点查必单行）的 data map。
fn only_row(resp: &DsqpResponse) -> &HashMap<String, Value> {
    assert_eq!(resp.data.len(), 1, "PK 点查应单行命中");
    &resp.data[0]
}

/// 断言 1：显式投影 `SELECT id, name` 走窄化，返回行只含 id + name（age 不出现）。
#[test]
fn projected_select_narrows_to_projection_columns() {
    let dir = tempfile::tempdir().unwrap();
    let (e, _storage) = pax_executor(dir.path());
    as_admin(&e, |e| {
        let filters = HashMap::from([("id".to_string(), json!(7))]);
        let fields = HashMap::from([("users".to_string(), vec!["id".to_string(), "name".to_string()])]);
        let resp = e.execute(&select_req(filters, fields)).expect("投影点查");
        assert_eq!(resp.total, Some(1));
        let row = only_row(&resp);
        // 只含投影列，age 不应出现
        assert!(row.contains_key("id"), "id 在投影内");
        assert!(row.contains_key("name"), "name 在投影内");
        assert!(!row.contains_key("age"), "未投影的 age 不出现（窄化生效）");
        assert_eq!(row.get("id").and_then(|v| v.as_i64()), Some(7));
        assert_eq!(row.get("name").and_then(|v| v.as_str()), Some("u7"));
    })
}

/// 断言 2：★ SELECT * 绝不窄化——返回全部 schema 列（回归守护）。
#[test]
fn select_star_returns_all_columns_no_narrow() {
    let dir = tempfile::tempdir().unwrap();
    let (e, _storage) = pax_executor(dir.path());
    as_admin(&e, |e| {
        let filters = HashMap::from([("id".to_string(), json!(7))]);
        let fields = HashMap::new(); // SELECT *：无投影
        let resp = e.execute(&select_req(filters, fields)).expect("SELECT * 点查");
        assert_eq!(resp.total, Some(1));
        let row = only_row(&resp);
        assert!(row.contains_key("id"), "id 在场");
        assert!(row.contains_key("name"), "name 在场（窄化 bug 会丢它）");
        assert!(row.contains_key("age"), "age 在场（窄化 bug 会丢它）");
        assert_eq!(row.get("id").and_then(|v| v.as_i64()), Some(7));
        assert_eq!(row.get("name").and_then(|v| v.as_str()), Some("u7"));
        assert_eq!(row.get("age").and_then(|v| v.as_i64()), Some(27));
    })
}

/// 断言 3：过滤引用列（非投影）须物化，二次过滤才正确。
/// `SELECT id WHERE id=7 AND age=27`：投影只看 id，但 age 必须参与过滤校验。
#[test]
fn filter_ref_column_included_in_needed_set() {
    let dir = tempfile::tempdir().unwrap();
    let (e, _storage) = pax_executor(dir.path());
    as_admin(&e, |e| {
        // 命中：id=7 且 age=27（7+20=27）
        let filters = HashMap::from([("id".to_string(), json!(7)), ("age".to_string(), json!(27))]);
        let fields = HashMap::from([("users".to_string(), vec!["id".to_string()])]);
        let resp = e.execute(&select_req(filters, fields.clone())).expect("投影+过滤点查");
        assert_eq!(resp.total, Some(1), "id=7 且 age=27 命中");
        let row = only_row(&resp);
        assert!(row.contains_key("id"));
        assert!(!row.contains_key("age"), "输出只含投影列 id");
        assert_eq!(row.get("id").and_then(|v| v.as_i64()), Some(7));

        // 反例：id=7 但 age=99（≠27）应被二次过滤排除 → 空结果
        let filters2 = HashMap::from([("id".to_string(), json!(7)), ("age".to_string(), json!(99))]);
        let resp2 = e.execute(&select_req(filters2, fields.clone())).expect("投影+过滤点查（不匹配）");
        assert_eq!(resp2.total, Some(0), "age 不匹配 → 二次过滤排除");
        assert!(resp2.data.is_empty());
    })
}
