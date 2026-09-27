//! nopk_dual_channel_tests（自 insert.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn pax_executor_with_nopk_table() -> DsqpExecutor {
    // 必须 PaxBackend：nopk 高水位 override 只在 PaxBackend（BitcaskBackend
    // 走 trait 默认 scan 兜底——语义同但不测性能路径）
    let storage = Arc::new(pks_storage::pax_backend::PaxBackend::new());
    let e = DsqpExecutor::new(Arc::clone(&storage) as Arc<dyn StorageBackend>)
        .with_authorizer(Arc::new(crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        ))));
    let entity = EntityDef {
        table_name: "t4n".into(),
        fields: vec![
            FieldDef { name: "x".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("t4n".into(), entity.clone());
    let _ = storage.create_table(&entity);
    e
}

fn req(op: DsqpOperation, data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: "t4n".into(),
        via: HashMap::new(),
        data,
        ..Default::default()
    }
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

#[test]
fn dual_channel_alternating_writes_no_overwrite() {
    let e = pax_executor_with_nopk_table();
    as_admin(&e, |e| {
        // 通道交替：DF 批量（next_nopk_keys 批量分配，pks_provider 同款）
        // → DSQP 单行 → DF 批量 → DSQP 单行
        for (batch_n, prefix) in [(3u64, "df-early"), (2u64, "df-late")] {
            let range = e.storage.next_nopk_keys("t4n", batch_n).unwrap();
            for k in range {
                let resp = e
                    .execute(&req(DsqpOperation::Insert, json!({ "x": format!("{prefix}-{k}") })))
                    .unwrap();
                assert!(resp.error.is_none(), "df insert k={k}: {:?}", resp.error);
            }
            // DSQP 单行（dispatch 的 nopk 分配路径）
            let resp = e
                .execute(&req(DsqpOperation::Insert, json!({ "x": "single" })))
                .unwrap();
            assert!(resp.error.is_none(), "dsqp insert: {:?}", resp.error);
        }
        let rows = e.storage.scan("t4n").unwrap();
        assert_eq!(rows.len(), 7, "3+1+2+1=7 行，无静默覆盖：{rows:?}");
        // key 全局唯一（撞键覆盖的指纹是 key 缺失）
        let mut keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), 7, "key 无重复：{keys:?}");
        // 值全部在场（t4n 值失踪 bug 的直接断言）——Row.values 按
        // field_names 序存 CompactValue，经 to_json_value 还原
        let vals: Vec<serde_json::Value> = rows
            .iter()
            .map(|r| {
                r.field_names
                    .iter()
                    .zip(r.values.iter())
                    .map(|(n, v)| (n.clone(), v.to_json_value()))
                    .collect::<serde_json::Map<String, serde_json::Value>>()
                    .into()
            })
            .collect();
        let x_vals: Vec<String> = vals
            .iter()
            .map(|v| v.get("x").and_then(|x| x.as_str()).unwrap_or("").to_string())
            .collect();
        assert_eq!(x_vals.iter().filter(|v| *v == "single").count(), 2, "两轮单行值都在：{x_vals:?}");
        assert_eq!(x_vals.iter().filter(|v| v.starts_with("df-early")).count(), 3, "{x_vals:?}");
        assert_eq!(x_vals.iter().filter(|v| v.starts_with("df-late")).count(), 2, "{x_vals:?}");
    })
}

#[test]
fn hwm_monotonic_across_channels() {
    let e = pax_executor_with_nopk_table();
    as_admin(&e, |e| {
        let r1 = e.storage.next_nopk_keys("t4n", 2).unwrap();
        // DSQP 单行（内部也走 next_nopk_keys）
        let resp = e
            .execute(&req(DsqpOperation::Insert, json!({ "x": 1 })))
            .unwrap();
        assert!(resp.error.is_none(), "{:?}", resp.error);
        let r2 = e.storage.next_nopk_keys("t4n", 3).unwrap();
        // 区间互不重叠且严格递增
        assert!(r2.start >= r1.end, "水位必须单调：r1={r1:?} r2={r2:?}");
        let rows = e.storage.scan("t4n").unwrap();
        assert_eq!(rows.len(), 1 + 0, "仅 DSQP 那 1 行落库（批量区间未写）");
    })
}
