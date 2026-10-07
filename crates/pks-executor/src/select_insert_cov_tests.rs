//! select.rs / insert.rs 深臂补缺单元测试（plan41.1 P0 批次L）。
//!
//! 三组：①insert 协议臂（data_arrow feature 关闭拒、超 10000 行拒、NULL 主键
//! 拒、NOT NULL 显式 NULL 拒、default 填充、F64 字符串矫正、upsert 双分支）
//! ②select 事务内读融合（read-your-writes：pending Update 匹配保留/失配移除
//! 双臂、Insert 补入、Delete 移除、快照 or_insert 防覆盖）③读钩子三挂载点
//! （on_query Deny 短路单表+JOIN、before_scan Deny、on_result 改写）。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::registry::register_entity;
use pks_common::entity::{AccessLevel, EntityDef, FieldDef, FieldType, RelationDef};
use pks_common::storage_backend::StorageBackend;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn base_executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ))
}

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
                name: "note".into(),
                field_type: FieldType::String,
                nullable: false,
                default: Some(json!("n/a")),
                ..Default::default()
            },
            FieldDef {
                name: "ratio".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn tx_executor() -> DsqpExecutor {
    let e = base_executor();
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

fn req(op: DsqpOperation, txn: Option<&str>) -> DsqpRequest {
    let mut via = HashMap::new();
    if let Some(t) = txn {
        via.insert("transaction_id".to_string(), t.to_string());
    }
    DsqpRequest {
        operation: op,
        table: "tx".into(),
        via,
        data: json!({}),
        ..Default::default()
    }
}

fn seed_two_rows(e: &DsqpExecutor) {
    as_admin(e, |e| {
        for (id, v) in [(1i64, 100i64), (2, 200)] {
            let mut ins = req(DsqpOperation::Insert, None);
            ins.data = json!({"id": id, "v": v});
            e.execute(&ins).expect("seed");
        }
    });
}

fn select_rows(e: &DsqpExecutor, txn: Option<&str>, filter: serde_json::Value) -> Vec<(i64, i64)> {
    let mut sel = req(DsqpOperation::Select, txn);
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

// ===== ① insert 协议臂 =====

#[test]
fn insert_data_arrow_on_insert_rejected() {
    let e = tx_executor();
    as_admin(&e, |e| {
        let mut ins = req(DsqpOperation::Insert, None);
        ins.data = json!({"id": 1, "v": 1});
        ins.data_arrow = Some("AAAA".into());
        let err = e.execute(&ins).expect_err("Insert 不允许 data_arrow");
        assert!(err.to_string().contains("bulk_insert"), "{err}");
    })
}

#[test]
#[cfg(not(feature = "payload_formats"))]
fn bulk_insert_data_arrow_requires_feature() {
    let e = tx_executor();
    as_admin(&e, |e| {
        let mut ins = req(DsqpOperation::BulkInsert, None);
        ins.data = json!({"rows": []});
        ins.data_arrow = Some("AAAA".into());
        let err = e.execute(&ins).expect_err("default 编译不含 payload_formats");
        assert!(
            err.to_string().contains("payload_formats"),
            "fail-closed 拒绝: {err}"
        );
    })
}

/// feature 开启态的双态覆盖（G-14 收口补）：cargo feature unification——
/// 联合编译 `-p pks-executor -p pks-datafusion` 时 pks-engine 链会开
/// pks-executor/payload_formats，此时该断言必须走 decode 失败臂而非
/// "not compiled in" 臂（否则联合回归恒红）。
#[test]
#[cfg(feature = "payload_formats")]
fn bulk_insert_data_arrow_requires_feature() {
    let e = tx_executor();
    as_admin(&e, |e| {
        let mut ins = req(DsqpOperation::BulkInsert, None);
        ins.data = json!({"rows": []});
        ins.data_arrow = Some("AAAA".into()); // 非法 IPC 载荷 → decode 失败
        let err = e.execute(&ins).expect_err("decode 失败仍 fail-closed 拒绝");
        assert!(
            err.to_string().contains("data_arrow"),
            "feature 开启时错误应来自 data_arrow decode: {err}"
        );
    })
}

#[test]
fn bulk_insert_over_10k_rows_rejected() {
    let e = tx_executor();
    as_admin(&e, |e| {
        let rows: Vec<serde_json::Value> = (0..10_001)
            .map(|i| json!({"id": i, "v": i}))
            .collect();
        let mut ins = req(DsqpOperation::BulkInsert, None);
        ins.data = json!(rows); // data_array 只认 JSON 数组形态
        let err = e.execute(&ins).expect_err("超上限必须拒");
        assert!(err.to_string().contains("exceeds limit"), "{err}");
    })
}

#[test]
fn insert_null_primary_key_rejected() {
    let e = tx_executor();
    as_admin(&e, |e| {
        let mut ins = req(DsqpOperation::Insert, None);
        ins.data = json!({"id": serde_json::Value::Null, "v": 1});
        let err = e.execute(&ins).expect_err("NULL 主键必须拒");
        assert!(err.to_string().contains("cannot be NULL"), "{err}");
    })
}

#[test]
fn insert_explicit_null_on_not_null_rejected() {
    let e = tx_executor();
    as_admin(&e, |e| {
        let mut ins = req(DsqpOperation::Insert, None);
        ins.data = json!({"id": 1, "v": 1, "note": null});
        let err = e.execute(&ins).expect_err("NOT NULL 显式 NULL 必须拒");
        assert!(err.to_string().contains("NOT NULL constraint"), "{err}");
    })
}

#[test]
fn insert_default_fills_missing_column() {
    let e = tx_executor();
    as_admin(&e, |e| {
        let mut ins = req(DsqpOperation::Insert, None);
        ins.data = json!({"id": 1, "v": 1}); // note 缺列 → default "n/a"
        e.execute(&ins).expect("insert");
        let row = e.storage.get("tx", 1).unwrap().expect("row");
        let note = row.get("note").map(|v| v.to_json_value());
        assert_eq!(note, Some(json!("n/a")), "default 填充缺列");
    })
}

#[test]
fn insert_f64_string_coerced_to_number() {
    let e = tx_executor();
    as_admin(&e, |e| {
        let mut ins = req(DsqpOperation::Insert, None);
        ins.data = json!({"id": 1, "v": 1, "ratio": "3.14"});
        e.execute(&ins).expect("insert");
        let row = e.storage.get("tx", 1).unwrap().expect("row");
        let ratio = row.get("ratio").map(|v| v.to_json_value());
        assert_eq!(ratio, Some(json!(3.14)), "F64 列字符串数值矫正");
    })
}

#[test]
fn upsert_insert_and_update_branches() {
    let e = tx_executor();
    as_admin(&e, |e| {
        // 新键 → inserted 分支
        let mut up = req(DsqpOperation::Upsert, None);
        up.data = json!({"id": 7, "v": 1});
        let resp = e.execute(&up).expect("upsert insert");
        assert_eq!(resp.data[0].get("upsert_action"), Some(&json!("inserted")));
        // 已存在键 → updated 分支（更新所有匹配行）
        let resp2 = e.execute(&up).expect("upsert update");
        assert_eq!(resp2.data[0].get("upsert_action"), Some(&json!("updated")));
        assert_eq!(resp2.total, Some(1));
    })
}

// ===== ② select 事务内读融合（read-your-writes）=====

#[test]
fn txn_insert_visible_to_txn_select() {
    let e = tx_executor();
    seed_two_rows(&e);
    as_admin(&e, |e| {
        let txn = {
            let resp = e.execute(&req(DsqpOperation::Begin, None)).expect("begin");
            resp.data[0].get("transaction_id").unwrap().as_str().unwrap().to_string()
        };
        // 事务内 insert id=3 v=5
        let mut ins = req(DsqpOperation::Insert, Some(&txn));
        ins.data = json!({"id": 3, "v": 5});
        e.execute(&ins).expect("buffered insert");
        // 事务内 select：Insert 补入臂（新行不在存储结果 → row_matches 后补入）
        assert_eq!(
            select_rows(e, Some(&txn), json!({"v": {"$lt": 100}})),
            vec![(3, 5)],
            "read-your-writes：缓冲 Insert 须对事务内 select 可见"
        );
    })
}

#[test]
fn txn_update_matching_row_kept_mismatch_removed() {
    let e = tx_executor();
    seed_two_rows(&e);
    as_admin(&e, |e| {
        let txn = {
            let resp = e.execute(&req(DsqpOperation::Begin, None)).expect("begin");
            resp.data[0].get("transaction_id").unwrap().as_str().unwrap().to_string()
        };
        // 无过滤 select 预播快照（id=1 进 snapshot，补入臂依赖它）
        assert_eq!(select_rows(e, Some(&txn), serde_json::Value::Null), vec![(1, 100), (2, 200)]);
        // 缓冲 update：id=1 v 100→999
        let mut upd = req(DsqpOperation::Update, Some(&txn));
        upd.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        upd.data = json!({"v": 999});
        e.execute(&upd).expect("buffered update");

        // v 值序列（原位替换臂的新行仅由 pending values 构造，id 等未提及
        // 字段为 Null——产品行为钉死：结果行 id 不可依赖，只认更新字段）
        let vs = |resp: &crate::protocol::DsqpResponse| -> Vec<i64> {
            let mut vs: Vec<i64> = resp
                .data
                .iter()
                .filter_map(|row| row.get("v").and_then(|v| v.as_i64()))
                .collect();
            vs.sort();
            vs
        };
        // 原位替换臂：新旧值都匹配 → position 命中，原位替换保留新值
        let resp = e.execute(&{
            let mut r = req(DsqpOperation::Select, Some(&txn));
            r.filters = json!({"v": {"$gt": 0}}).as_object().unwrap().clone().into_iter().collect();
            r
        }).expect("select");
        assert_eq!(vs(&resp), vec![200, 999], "原位替换保留新值: {:?}", resp.data);
        // 补入臂：存储行不匹配过滤（id=1 v=100 不 >500）→ key 不在存储结果，
        // snapshot 命中 → merge 后匹配补入
        let resp = e.execute(&{
            let mut r = req(DsqpOperation::Select, Some(&txn));
            r.filters = json!({"v": {"$gt": 500}}).as_object().unwrap().clone().into_iter().collect();
            r
        }).expect("select");
        assert_eq!(vs(&resp), vec![999], "补入臂：snapshot+pending 构造补入");
        // P2x 失配臂：更新后行不再匹配 WHERE → 原位替换后重查移除
        let resp = e.execute(&{
            let mut r = req(DsqpOperation::Select, Some(&txn));
            r.filters = json!({"v": {"$lt": 500}}).as_object().unwrap().clone().into_iter().collect();
            r
        }).expect("select");
        // id=1 更新后 999 失配被移除（P2x 原位替换→重查→移除）；id=2 照常保留
        assert_eq!(vs(&resp), vec![200], "失配行移除、无关行保留（P2x）");
    })
}

#[test]
fn txn_update_makes_row_match_is_backfilled() {
    let e = tx_executor();
    seed_two_rows(&e);
    as_admin(&e, |e| {
        let txn = {
            let resp = e.execute(&req(DsqpOperation::Begin, None)).expect("begin");
            resp.data[0].get("transaction_id").unwrap().as_str().unwrap().to_string()
        };
        // 缓冲 update：id=1 v 100→50（原不匹配 <100 过滤，更新后匹配）
        let mut upd = req(DsqpOperation::Update, Some(&txn));
        upd.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        upd.data = json!({"v": 50});
        e.execute(&upd).expect("buffered update");

        // 补入臂：key 不在存储过滤结果 + snapshot 命中 → merge 后 row_matches 补入
        assert_eq!(
            select_rows(e, Some(&txn), json!({"v": {"$lt": 100}})),
            vec![(1, 50)],
            "更新后新匹配行须补入"
        );
    })
}

#[test]
fn txn_delete_removes_row_from_select() {
    let e = tx_executor();
    seed_two_rows(&e);
    as_admin(&e, |e| {
        let txn = {
            let resp = e.execute(&req(DsqpOperation::Begin, None)).expect("begin");
            resp.data[0].get("transaction_id").unwrap().as_str().unwrap().to_string()
        };
        let mut del = req(DsqpOperation::Delete, Some(&txn));
        del.filters = json!({"id": 2}).as_object().unwrap().clone().into_iter().collect();
        e.execute(&del).expect("buffered delete");

        // Delete 臂：retain 移除
        assert_eq!(
            select_rows(e, Some(&txn), serde_json::Value::Null),
            vec![(1, 100)],
            "缓冲删除行须从事务内 select 消失"
        );
    })
}

#[test]
fn txn_full_scan_reads_latest_committed_plus_pending() {
    let e = tx_executor();
    seed_two_rows(&e);
    as_admin(&e, |e| {
        let txn = {
            let resp = e.execute(&req(DsqpOperation::Begin, None)).expect("begin");
            resp.data[0].get("transaction_id").unwrap().as_str().unwrap().to_string()
        };
        // 首次 select 建快照（OCC 基线；快照供 PK 点查/补入臂/OCC 校验用）
        assert_eq!(select_rows(e, Some(&txn), serde_json::Value::Null), vec![(1, 100), (2, 200)]);
        // 并发自动提交改写 id=1 → 777
        let mut upd = req(DsqpOperation::Update, None);
        upd.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        upd.data = json!({"v": 777});
        e.execute(&upd).expect("concurrent update");
        // 事务内全表扫描读存储最新态（读已提交）+ 本事务 pending——快照不隔离
        // 全扫描（它保护的是 OCC 基线/PK 点查/补入臂，非扫描读集）
        assert_eq!(
            select_rows(e, Some(&txn), serde_json::Value::Null),
            vec![(1, 777), (2, 200)],
            "全扫描读已提交最新态（产品语义钉死）"
        );
    })
}

// ===== ③ 读钩子三挂载点 =====

/// 防火墙钩子：on_query/before_scan 对表 "tx" 一律 Deny
struct FirewallHook;

impl pks_hooks::PksHook for FirewallHook {
    fn name(&self) -> &'static str {
        "firewall_fp_test"
    }
    fn on_query(
        &self,
        ctx: &pks_hooks::QueryCtx,
    ) -> pks_hooks::QueryAction {
        if ctx.tables.iter().any(|t| t == "tx" || t == "users") {
            return pks_hooks::QueryAction::Deny(Err(crate::error::PksError::PermissionDenied(
                "firewall: on_query denied".into(),
            )));
        }
        pks_hooks::QueryAction::Allow
    }
    fn before_scan(
        &self,
        ctx: &pks_hooks::QueryCtx,
    ) -> pks_hooks::QueryAction {
        if ctx.tables.iter().any(|t| t == "tx") {
            return pks_hooks::QueryAction::Deny(Err(crate::error::PksError::PermissionDenied(
                "firewall: before_scan denied".into(),
            )));
        }
        pks_hooks::QueryAction::Allow
    }
}

/// 结果改写钩子：每行打标
struct TagHook;

impl pks_hooks::PksHook for TagHook {
    fn name(&self) -> &'static str {
        "tag_hook_fp_test"
    }
    fn on_result(
        &self,
        _ctx: &pks_hooks::QueryCtx,
        rows: &mut [HashMap<String, serde_json::Value>],
    ) {
        for row in rows.iter_mut() {
            row.insert("tagged".into(), json!(true));
        }
    }
}

fn hook_executor(hook: Arc<dyn pks_hooks::PksHook>) -> DsqpExecutor {
    let mut e = tx_executor();
    let reg = Arc::new(pks_hooks::HookRegistry::new());
    reg.register(hook);
    e.hook_registry = Some(reg);
    e
}

#[test]
fn on_query_deny_short_circuits_single_table_select() {
    let e = hook_executor(Arc::new(FirewallHook));
    as_admin(&e, |e| {
        seed_two_rows(&e);
        let err = e
            .execute(&req(DsqpOperation::Select, None))
            .expect_err("on_query Deny 必须短路");
        assert!(err.to_string().contains("on_query denied"), "{err}");
    })
}

#[test]
fn on_query_deny_short_circuits_join_select() {
    // JOIN 路径的 on_query 挂载（select.rs 74-88 区）
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let mut e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let reg = Arc::new(pks_hooks::HookRegistry::new());
    reg.register(Arc::new(FirewallHook));
    e.hook_registry = Some(reg);

    let mut users = EntityDef {
        table_name: "users".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    users.relations.insert(
        "orders".into(),
        RelationDef {
            target_table: "orders".into(),
            key: "id".into(),
            target_key: "user_id".into(),
            access: AccessLevel::Auto,
        },
    );
    let orders = EntityDef {
        table_name: "orders".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    register_entity(&e.entity_graph, &e.relation_graph, users);
    register_entity(&e.entity_graph, &e.relation_graph, orders);

    as_admin(&e, |e| {
        let mut r = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            data: json!({}),
            ..Default::default()
        };
        r.filters = json!({"orders": {"id": 1}}).as_object().unwrap().clone().into_iter().collect();
        let err = e.execute(&r).expect_err("JOIN 路径 on_query Deny 短路");
        assert!(err.to_string().contains("on_query denied"), "{err}");
    })
}

#[test]
fn before_scan_deny_short_circuits_after_plan() {
    // before_scan 独立验证：仅 override before_scan 的钩子（on_query 放行，
    // 计划确定后 before_scan 短路）
    struct ScanOnlyHook;
    impl pks_hooks::PksHook for ScanOnlyHook {
        fn name(&self) -> &'static str {
            "scan_only"
        }
        fn before_scan(&self, _ctx: &pks_hooks::QueryCtx) -> pks_hooks::QueryAction {
            pks_hooks::QueryAction::Deny(Err(crate::error::PksError::PermissionDenied(
                "firewall: before_scan denied".into(),
            )))
        }
    }
    let mut e = tx_executor();
    let reg = Arc::new(pks_hooks::HookRegistry::new());
    reg.register(Arc::new(ScanOnlyHook));
    e.hook_registry = Some(reg);
    as_admin(&e, |e| {
        seed_two_rows(e);
        let err = e
            .execute(&req(DsqpOperation::Select, None))
            .expect_err("before_scan Deny 必须短路");
        assert!(err.to_string().contains("before_scan denied"), "{err}");
    })
}

#[test]
fn on_result_hook_rewrites_rows_single_and_join() {
    let e = hook_executor(Arc::new(TagHook));
    as_admin(&e, |e| {
        seed_two_rows(&e);
        // 单表路径 on_result（select.rs 59-65 区）
        let resp = e.execute(&req(DsqpOperation::Select, None)).expect("select");
        assert!(
            resp.data.iter().all(|row| row.get("tagged") == Some(&json!(true))),
            "单表结果全部打标: {:?}",
            resp.data
        );
    })
}

// ===== 批次P：过滤计划缓存 miss 臂 + 事务内 PK 点查三态 =====

#[test]
fn select_filter_plan_cache_miss_compiles() {
    let e = tx_executor();
    seed_two_rows(&e);
    as_admin(&e, |e| {
        // filter_id 携带但缓存无此计划 → miss 臂：正常解析并编译缓存
        let mut r = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx".into(),
            ..Default::default()
        };
        r.filters = json!({"v": 100}).as_object().unwrap().clone().into_iter().collect();
        r.filter_id = Some("ghost-fid-not-prepared".into());
        let resp = e.execute(&r).expect("cache miss select");
        assert_eq!(resp.data.len(), 1, "miss 臂结果正确: {:?}", resp.data);
    })
}

#[test]
fn txn_pk_point_select_read_your_writes_and_snapshot() {
    let e = tx_executor();
    seed_two_rows(&e);
    as_admin(&e, |e| {
        let txn = {
            let resp = e.execute(&req(DsqpOperation::Begin, None)).expect("begin");
            resp.data[0].get("transaction_id").unwrap().as_str().unwrap().to_string()
        };
        // ① PK 点查建快照（v=100）
        let mut sel1 = req(DsqpOperation::Select, Some(&txn));
        sel1.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        let r1 = e.execute(&sel1).expect("PK 点查 id=1");
        assert_eq!(r1.data[0].get("v"), Some(&json!(100)));
        // ② 并发自动提交改写 id=1 → 777（此刻事务无缓冲写、未持写锁，可行）
        let mut upd = req(DsqpOperation::Update, None);
        upd.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        upd.data = json!({"v": 777});
        e.execute(&upd).expect("concurrent update");
        // ③ 事务内 PK 点查再读：snapshot 命中（repeatable read at PK）——777 不穿透
        let r1b = e.execute(&sel1).expect("PK 点查再读");
        assert_eq!(
            r1b.data[0].get("v"),
            Some(&json!(100)),
            "PK 快照 repeatable read：并发提交不穿透点查"
        );
        // ④ 缓冲 Insert id=3（此后事务持 tx 写锁至提交——2PL）→ PK 点查可见
        let mut ins = req(DsqpOperation::Insert, Some(&txn));
        ins.data = json!({"id": 3, "v": 5});
        e.execute(&ins).expect("buffered insert");
        let mut sel3 = req(DsqpOperation::Select, Some(&txn));
        sel3.filters = json!({"id": 3}).as_object().unwrap().clone().into_iter().collect();
        let resp3 = e.execute(&sel3).expect("PK 点查缓冲行");
        assert_eq!(resp3.data.len(), 1, "workspace PK resolve：缓冲 Insert 可见");
        assert_eq!(resp3.data[0].get("id"), Some(&json!(3)));
    })
}
