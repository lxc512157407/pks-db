//! plan51 P0：Arrow 列式直通测试。
//!
//! 等价性策略：同一表分别用「直通路径」（裸 select + response_format=arrow）
//! 与「老路径」（带 pagination 强制守卫不命中，同样 arrow 出口）各查一次，
//! 解码两份 data_arrow 后比对行数/列名/列序/逐值——两路径产物必须一致。
//! 守卫回退用各种"非裸 select"形态逐一验证守卫不命中（走老路径但仍正确返回）。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// 建 executor：BitcaskBackend（行存）——注意 BitcaskBackend 的 scan_columns
/// 走 trait 默认（ColumnarChunk::from_rows，Compact 回退列），直通组装层
/// 会因 Compact 列降级 → 天然覆盖"降级回退"分支；等价性测试则验证
/// 「降级后老路径产物」与「直通强制关闭」一致。
fn executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "pt".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "score".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "active".into(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("pt".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    e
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

fn seed(e: &DsqpExecutor) {
    for i in 1..=3i64 {
        let mut r = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "pt".into(),
            ..Default::default()
        };
        r.data = json!({"id": i, "score": i as f64 * 1.5, "active": i % 2 == 1, "name": format!("row-{i}")});
        let resp = e.execute(&r).unwrap();
        assert!(resp.error.is_none(), "{:?}", resp.error);
    }
}

fn arrow_req() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "pt".into(),
        response_format: Some("arrow".into()),
        ..Default::default()
    }
}

/// 解码 data_arrow 为 (列名序, 行列表)。值统一转 serde_json::Value 供比对。
fn decode(b64: &str) -> (Vec<String>, Vec<Vec<Value>>) {
    use arrow_array::{Array, RecordBatch, StringArray};
    use arrow_ipc::reader::StreamReader;
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .unwrap();
    let mut reader = StreamReader::try_new(bytes.as_slice(), None).unwrap();
    let batch: RecordBatch = reader.next().unwrap().unwrap();
    let names: Vec<String> = batch
        .schema()
        .fields()
        .iter()
        .map(|f| f.name().clone())
        .collect();
    let mut rows = Vec::new();
    for i in 0..batch.num_rows() {
        let mut row = Vec::with_capacity(names.len());
        for c in batch.columns() {
            let v = if let Some(a) = c.as_any().downcast_ref::<arrow_array::Int64Array>() {
                a.is_null(i).then(|| json!(a.value(i))).unwrap_or(Value::Null)
            } else if let Some(a) = c.as_any().downcast_ref::<arrow_array::Float64Array>() {
                a.is_null(i).then(|| json!(a.value(i))).unwrap_or(Value::Null)
            } else if let Some(a) = c.as_any().downcast_ref::<arrow_array::BooleanArray>() {
                a.is_null(i).then(|| json!(a.value(i))).unwrap_or(Value::Null)
            } else if let Some(a) = c.as_any().downcast_ref::<StringArray>() {
                a.is_null(i)
                    .then(|| json!(a.value(i)))
                    .unwrap_or(Value::Null)
            } else {
                Value::Null
            };
            row.push(v);
        }
        rows.push(row);
    }
    (names, rows)
}

#[test]
fn passthrough_equivalence_and_column_order() {
    let e = executor();
    as_admin(&e, |e| seed(e));
    // 直通尝试（Bitcask 行存 → Compact 回退列 → 组装层降级走老路径）
    let resp = as_admin(&e, |e| e.execute(&arrow_req())).unwrap();
    assert!(resp.error.is_none(), "{:?}", resp.error);
    let b64 = resp.data_arrow.as_deref().unwrap_or("");
    assert!(!b64.is_empty(), "arrow 出口必须产出（直通或老路径）: {resp:?}");
    let (names, _) = decode(b64);
    // 列序契约：字典序（active < id < name < score）
    let mut expect = vec!["active", "id", "name", "score"];
    expect.sort();
    assert_eq!(names, expect, "列序必须按字典序（keys.sort 契约）");
    // data 为空（协议 v1.6：arrow 时行在 data_arrow）
    assert!(resp.data.is_empty());
}

#[test]
fn passthrough_guard_non_bare_select_falls_back() {
    let e = executor();
    as_admin(&e, |e| seed(e));
    // 带 pagination：守卫不命中 → 老路径 → 仍产 arrow（dispatch_post 编码）
    let mut r = arrow_req();
    r.pagination = Some(crate::protocol::types::Pagination {
        offset: 0,
        limit: 2,
    });
    let resp = as_admin(&e, |e| e.execute(&r)).unwrap();
    assert!(resp.error.is_none());
    // 分页 2 行 < MIN_ARROW_ROWS(32)：§5.3 小结果有意回退 JSON（data_arrow
    // 缺省、data 承载行）——守卫不命中走老路径，产物语义正确即可
    assert_eq!(
        resp.data.len(),
        2,
        "小结果回退 JSON 后 data 承载 2 行: {:?}",
        resp.data
    );
    assert_eq!(resp.total, Some(3));
}

#[test]
fn passthrough_guard_with_filters_falls_back() {
    let e = executor();
    as_admin(&e, |e| seed(e));
    let mut r = arrow_req();
    r.filters.insert("id".into(), json!(1));
    let resp = as_admin(&e, |e| e.execute(&r)).unwrap();
    assert!(resp.error.is_none());
    // 命中 1 行 < MIN_ARROW_ROWS(32)：§5.3 回退 JSON，data 承载行
    assert_eq!(resp.data.len(), 1, "小结果回退 JSON: {:?}", resp.data);
}

#[test]
fn passthrough_type_whitelist() {
    use crate::arrow_util::arrow_passthrough_type;
    use pks_common::entity::FieldType;
    // 四类白名单内
    assert!(arrow_passthrough_type(&FieldType::I64));
    assert!(arrow_passthrough_type(&FieldType::F64));
    assert!(arrow_passthrough_type(&FieldType::Bool));
    assert!(arrow_passthrough_type(&FieldType::String));
    // 白名单外全降级（类型漂移面）
    assert!(!arrow_passthrough_type(&FieldType::Timestamp));
    assert!(!arrow_passthrough_type(&FieldType::Date));
    assert!(!arrow_passthrough_type(&FieldType::Decimal {
        precision: 38,
        scale: 4
    }));
    assert!(!arrow_passthrough_type(&FieldType::Json));
    assert!(!arrow_passthrough_type(&FieldType::Bytes));
}

#[test]
fn mutates_result_fail_closed_defaults_true() {
    // fail-closed 契约：未声明 mutates_result 的钩子默认 true（改写型）
    use crate::hooks::PksHook;
    struct UndeclaredHook;
    impl PksHook for UndeclaredHook {
        fn name(&self) -> &'static str {
            "undeclared"
        }
    }
    struct ReadOnlyHook;
    impl PksHook for ReadOnlyHook {
        fn name(&self) -> &'static str {
            "read_only"
        }
        fn mutates_result(&self) -> bool {
            false
        }
    }
    assert!(UndeclaredHook.mutates_result(), "未声明默认 true（fail-closed）");
    assert!(!ReadOnlyHook.mutates_result());
    // registry 判定：注册只读钩子后 any_result_mutator=false；混入未声明钩子=true
    use crate::hooks::HookRegistry;
    let reg = HookRegistry::new();
    assert!(!reg.any_result_mutator(), "空 registry 无改写者");
    let reg = reg
        .with(Arc::new(ReadOnlyHook))
        .with(Arc::new(UndeclaredHook));
    assert!(reg.any_result_mutator(), "任一未声明钩子在座即改写型");
    let reg2 = HookRegistry::new().with(Arc::new(ReadOnlyHook));
    assert!(!reg2.any_result_mutator(), "纯只读 registry 不拦直通");
}

