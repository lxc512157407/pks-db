//! state.rs builder 家族 + select GSI/fast_path/投影/扫描预算/过滤计划缓存 +
//! insert uid 回填 + F4 flush 失败臂（failpoints）单元测试（plan41.1 P0 批次N）。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

fn tx_entity() -> EntityDef {
    EntityDef {
        table_name: "tx".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn tx_executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = tx_entity();
    e.entity_graph.insert("tx".into(), entity.clone());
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

fn select_pairs(e: &DsqpExecutor, filter: serde_json::Value) -> Vec<(i64, i64)> {
    let mut sel = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "tx".into(),
        ..Default::default()
    };
    if !filter.is_null() {
        sel.filters = filter.as_object().unwrap().clone().into_iter().collect();
    }
    let resp = e.execute(&sel).expect("select");
    let mut pairs: Vec<(i64, i64)> = resp
        .data
        .iter()
        .filter_map(|row| {
            Some((
                row.get("id")?.as_i64()?,
                row.get("v").and_then(|v| v.as_i64()).unwrap_or(0),
            ))
        })
        .collect();
    pairs.sort();
    pairs
}

// ===== state.rs builder 家族 =====

#[test]
fn builder_family_chain_all_injections() {
    let dir = tempfile::tempdir().unwrap();
    let locks: Arc<dashmap::DashMap<String, Arc<crate::table_lock::TxnTableLock>>> =
        Arc::new(dashmap::DashMap::new());
    let gens: Arc<dashmap::DashMap<String, Arc<AtomicU64>>> = Arc::new(dashmap::DashMap::new());
    let graph: Arc<dashmap::DashMap<String, EntityDef>> = Arc::new(dashmap::DashMap::new());
    let entity = tx_entity();

    let e = DsqpExecutor::new(Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    ))
    .with_entity_graph(graph.clone())
    .with_relation_graph(Arc::new(pks_common::entity::RelationGraph::new()))
    .with_cache_manager(Arc::new(crate::cache::CacheManager::with_defaults()))
    .with_ttl_manager(Arc::new(crate::storage::ttl::TtlManager::new()))
    .with_audit_manager(Arc::new(crate::protocol::audit_log::AuditLogManager::new()))
    .with_camal_cache(Arc::new(crate::storage::camal_tuner::CamalParamsCache::new()))
    .with_saga_journal_dir(dir.path().to_path_buf())
    .with_saga_journal_dir_opt(Some(dir.path().join("opt")))
    .with_persist_dir(None)
    .with_table_locks(locks.clone())
    .with_table_generations(gens.clone())
    .with_region_manager(Some(Arc::new(pks_bitcask::region::RegionManager::new())))
    .with_authorizer(Arc::new(crate::auth::rbac::RbacAuthorizer::new(Arc::new(
        crate::auth::rbac::RoleRegistry::default(),
    ))));

    graph.insert("tx".into(), entity.clone());
    let _ = e.storage.create_table(&entity);

    // 注入的共享图生效：经注入图建表可见
    assert!(e.get_entity("tx").is_some(), "with_entity_graph 注入生效");
    // 注入的锁 map 生效：acquire 后锁登记进共享 map
    as_admin(&e, |e| {
        e.acquire_write_lock("tx", Some("bt")).expect("获锁");
        assert!(e.holds_write_lock("bt", "tx"));
        e.release_all_write_locks("bt");
        // TTL 注入共享实例生效：注册后可见
        e.ttl_manager.register("tx", 1, 3600);
        assert!(e.ttl_manager.has_ttl("tx", 1));
        // 正常 select 全链路
        assert_eq!(select_pairs_lite(e), Vec::<(i64, i64)>::new());
    });
}

fn select_pairs_lite(e: &DsqpExecutor) -> Vec<(i64, i64)> {
    let resp = e
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx".into(),
            ..Default::default()
        })
        .expect("select");
    resp.data
        .iter()
        .filter_map(|row| Some((row.get("id")?.as_i64()?, 0)))
        .collect()
}

#[test]
fn with_column_security_non_permissive_registers_hook() {
    // 非空策略（非 permissive）→ with_column_security 注册 ColumnSecurityHook
    let policy = crate::auth::column_security::ColumnSecurityPolicy::new()
        .allow_role("tx", "v", "auditor");
    let e = base_executor().with_column_security(crate::auth::ColumnSecurity::new(policy));
    assert!(e.hook_registry.is_some(), "非 permissive 策略必须注册钩子");
    // permissive（空策略）→ 不注册
    let e2 = base_executor().with_column_security(crate::auth::ColumnSecurity::permissive());
    assert!(e2.hook_registry.is_none(), "permissive 不注册（零开销）");
}

fn base_executor() -> DsqpExecutor {
    tx_executor()
}

// ===== select.rs：GSI 命中 / fast_path / optimizer / 投影 / 预算 / 过滤计划缓存 =====

fn seed_status_rows(e: &DsqpExecutor) {
    as_admin(e, |e| {
        for (id, v, status) in [(1i64, 10i64, "active"), (2, 20, "active"), (3, 30, "inactive")] {
            let mut ins = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "tx".into(),
                data: json!({"id": id, "v": v, "status": status}),
                ..Default::default()
            };
            ins.data = ins.data.clone();
            e.execute(&ins).expect("seed");
        }
    })
}

#[test]
fn select_gsi_hit_path_point_lookups() {
    let e = tx_executor();
    seed_status_rows(&e);
    as_admin(&e, |e| {
        // 首次带过滤 select：ensure_global_secondary_index 冷启动建 GSI，
        // probe_gsi 字符串等值命中 → 点查 + filter_rows 后过滤
        let resp = e.execute(&{
            let mut r = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "tx".into(),
                ..Default::default()
            };
            r.filters = json!({"status": "active"})
                .as_object()
                .unwrap()
                .clone()
                .into_iter()
                .collect();
            r
        }).expect("gsi select");
        assert_eq!(resp.status, "success");
        assert_eq!(resp.data.len(), 2, "GSI 命中 active 两行: {:?}", resp.data);
        // GSI 已初始化
        assert!(e.gsi.read().is_table_initialized("tx"));
    })
}

#[test]
fn select_fast_path_and_optimizer_arms() {
    let e = tx_executor();
    seed_status_rows(&e);
    as_admin(&e, |e| {
        // fast_path 臂：数值等值过滤（种子 v=10/20/30；GSI as_str 不命中 → probe 跳过）
        let resp = e.execute(&{
            let mut r = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "tx".into(),
                ..Default::default()
            };
            r.filters = json!({"v": 10}).as_object().unwrap().clone().into_iter().collect();
            r
        }).expect("fast path select");
        assert_eq!(resp.data.len(), 1, "等值过滤命中一行: {:?}", resp.data);

        // optimizer 臂：范围过滤（fast_path=false）→ scan_filtered_optimized
        let resp2 = e.execute(&{
            let mut r = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "tx".into(),
                ..Default::default()
            };
            r.filters = json!({"v": {"$gt": 15}}).as_object().unwrap().clone().into_iter().collect();
            r
        }).expect("optimizer select");
        assert_eq!(resp2.data.len(), 2, "范围过滤两行: {:?}", resp2.data);
    })
}

#[test]
fn select_projection_path_scans_projected_columns() {
    let e = tx_executor();
    seed_status_rows(&e);
    as_admin(&e, |e| {
        let mut r = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx".into(),
            ..Default::default()
        };
        r.fields.insert("tx".into(), vec!["id".into(), "v".into()]);
        r.filters = json!({"v": {"$gt": 15}}).as_object().unwrap().clone().into_iter().collect();
        let resp = e.execute(&r).expect("投影 select");
        assert_eq!(resp.data.len(), 2, "范围过滤两行: {:?}", resp.data);
        // 投影列值正确（后处理可能重展开全列，只锁值契约）
        let vs: Vec<i64> = resp
            .data
            .iter()
            .filter_map(|row| row.get("v").and_then(|v| v.as_i64()))
            .collect();
        assert_eq!(vs, vec![20, 30], "投影列值: {vs:?}");
    })
}

#[test]
fn select_scan_budget_exceeded_rejected() {
    let mut e = tx_executor();
    e.max_scan_rows = 1; // 收紧预算
    seed_two_rows_n(&e, 3);
    as_admin(&e, |e| {
        let err = e
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "tx".into(),
                ..Default::default()
            })
            .expect_err("3 行 > 预算 1 必须拒");
        assert!(err.to_string().contains("scan budget"), "{err}");
    })
}

fn seed_two_rows_n(e: &DsqpExecutor, n: i64) {
    as_admin(e, |e| {
        for id in 1..=n {
            let mut ins = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "tx".into(),
                data: json!({"id": id, "v": id * 10}),
                ..Default::default()
            };
            ins.data = ins.data.clone();
            e.execute(&ins).expect("seed");
        }
    })
}

#[test]
fn select_filter_plan_cache_hit_path() {
    let e = tx_executor();
    seed_status_rows(&e);
    as_admin(&e, |e| {
        // 预编译过滤计划 → select 携带 filter_id → resolve_filters 命中缓存臂
        let filters = json!({"status": "active"}).as_object().unwrap().clone().into_iter().collect();
        let fid = e.cache_manager.prepare_filter(&filters);
        let mut r = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx".into(),
            ..Default::default()
        };
        r.filters = filters;
        r.filter_id = Some(fid);
        let resp = e.execute(&r).expect("filter plan cache select");
        assert_eq!(resp.data.len(), 2, "缓存计划执行结果一致: {:?}", resp.data);
    })
}

// ===== insert.rs：uid 回填（同步臂）=====

#[test]
fn insert_with_uid_field_backfills_uid() {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "u".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "_pks_uid".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("u".into(), entity.clone());
    let _ = e.storage.create_table(&entity);

    as_admin(&e, |e| {
        let mut ins = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "u".into(),
            data: json!({"id": 1}),
            ..Default::default()
        };
        ins.data = ins.data.clone();
        e.execute(&ins).expect("insert");
        // 同步回填臂（测试进程无 tokio runtime）——行 _pks_uid 已填
        let row = e.storage.get("u", 1).unwrap().expect("row");
        let uid = row.get("_pks_uid").map(|v| v.to_json_value());
        assert!(
            matches!(&uid, Some(s) if s.is_string() && s.as_str().unwrap().starts_with("pks-")),
            "uid 已回填且格式 pks-*: {uid:?}"
        );
    })
}
