//! occ 快照 None 假红根因诊断固化（plan41.1 R16 补8 挂账项结案证据）。
//!
//! ## 根因链（2026-09-19 专项轮次实锤；2026-10-13 勘误见下）
//!
//! 1. **测试夹具陷阱**：executor 测试只把 EntityDef 注册进 executor 侧
//!    `entity_graph`，未 `inject_entity_graph` 注入 storage（bitcask）侧——
//!    生产路径由 `PksDb` 同步注入两侧，测试夹具极易漏掉 storage 侧。
//! 2. **K9 批量直灌**：executor 侧 schema 判定 `v3_layout_compatible` 通过后
//!    走 `insert_many_binary` 写 V3（schema-aware typeless）布局。
//! 3. ~~**读不回**：get/scan 反序列化需要 storage 侧 entity_graph~~
//!    **（2026-10-13 勘误：该指纹已被 plan64 时代链路自然治愈）**——
//!    storage 侧无 schema 时 `serialize_values_safe(schema_available=false)`
//!    落盘的是**自描述 BINCODE**（非 V3），自描述格式按内嵌字段名解码、
//!    不依赖 storage 侧 schema → get/scan 均可读回。旧"count=1 + get=None
//!    决定性指纹"不再成立；executor-only schema 下全链路可见。
//! 4. **occ 假红机制**（历史）：显式事务点查用 storage.get 建 OCC 快照 →
//!    当时 get=None → 快照 None → 诊断断言假红。occ 契约本身不受影响。
//!
//! ## 本文件钉死的行为（2026-10-13 按新语义改写）
//! - storage 侧无 schema 时 insert 数据 get/scan **可见**（自描述 BINCODE
//!   兜底）——旧陷阱形态已治愈，锚定防回归；
//! - 注入 storage 侧 schema 后全链路可见——正确夹具形态的参照。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::principal::Principal;
use pks_common::storage_backend::StorageBackend;
use serde_json::json;
use std::sync::Arc;

fn entity_def() -> EntityDef {
    EntityDef {
        table_name: "t".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// 只注册 executor 侧 schema（陷阱形态）。
fn executor_only_schema() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    e.entity_graph.insert("t".into(), entity_def());
    e
}

/// 两侧同步注册（正确形态）：executor + storage 各持一份同源 schema。
fn dual_side_schema() -> DsqpExecutor {
    let bitcask = pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap();
    let graph = Arc::new(dashmap::DashMap::new());
    graph.insert("t".into(), entity_def());
    // storage 侧注入（生产路径由 PksDb 负责）
    bitcask.inject_entity_graph(Arc::clone(&graph));
    let e = DsqpExecutor::new(Arc::new(bitcask)).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    e.entity_graph.insert("t".into(), entity_def());
    e
}

fn insert_one(e: &DsqpExecutor) -> (Option<u64>, Vec<i64>, bool, u64) {
    crate::auth::principal_context::scope_with_auth_sync(
        Some(Principal::super_admin("root")),
        None,
        || {
            let pre = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "t".into(),
                data: json!({"id": 1, "v": 100}),
                ..Default::default()
            };
            let resp = e.execute(&pre).expect("insert ok");
            let keys: Vec<i64> =
                e.storage.scan("t").unwrap_or_default().into_iter().map(|r| r.key).collect();
            let get_ok = e.storage.get("t", 1).unwrap().is_some();
            let count = e.storage.count("t").unwrap_or(0);
            (resp.total, keys, get_ok, count)
        },
    )
}

#[test]
fn executor_only_schema_insert_invisible_fingerprint() {
    // 夹具陷阱指纹（2026-10-13 按新语义改写）：executor-only schema → insert
    // 报成功（total=1）且 get/scan 均可见——storage 侧无 schema 时落盘自描述
    // BINCODE（serialize_values_safe schema_available=false 分支），按内嵌
    // 字段名解码不依赖 storage 侧 entity_graph，旧"读不回"陷阱已治愈。
    // 旧指纹（count=1 + get=None + scan 丢行）留存于 git 历史本文件 v<本次>。
    let e = executor_only_schema();
    let (total, keys, get_ok, count) = insert_one(&e);
    assert_eq!(total, Some(1), "insert 自身必须报成功");
    assert_eq!(count, 1, "engine key 计数可见");
    assert!(get_ok, "无 schema 落盘走自描述 BINCODE，get 应读回（新契约）");
    assert_eq!(keys.len(), 1, "scan 应可见（自描述行按内嵌名解码，新契约）");
}

#[test]
fn dual_side_schema_insert_fully_visible() {
    // 正确夹具参照：两侧同步注册 → insert 后 get/scan/count 全可见。
    // 显式事务 OCC 点查快照在此形态下才会是 Some（occ 契约测试的正确地基）。
    let e = dual_side_schema();
    let (total, keys, get_ok, count) = insert_one(&e);
    assert_eq!(total, Some(1));
    assert_eq!(count, 1);
    assert!(get_ok, "storage 侧有 schema → get 可见");
    assert_eq!(keys, vec![1], "storage 侧有 schema → scan 可见");
}
