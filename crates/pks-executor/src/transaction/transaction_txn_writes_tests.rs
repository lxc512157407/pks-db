//! transaction.rs 显式事务 Update/Delete 刷盘路径补缺（plan41.1 P0 批次H）。
//!
//! txn_deep_tests/transaction_state_fp_tests 以 Insert 为主；本文件钉死
//! Update 双语义（Put 整行替换 / Patch 合并已有值 🟡-17.24）、Delete 刷盘、
//! OCC 冲突三臂（并发删行 Some→None）、H5 TTL 随缓冲携带落盘后补注册、
//! embed 字段触发辅助索引重建（table_needs_aux_index 的 has_embed 臂）、
//! begin/rollback 侧锁中毒传播（B76 全口）。
//! plan61 P1.1 增补：隔离级声明落态 + commit 分级校验。

use super::DsqpExecutor;
use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use pks_common::backend_utils::IsolationLevel;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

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
        ],
        ..Default::default()
    };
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

fn begin(e: &DsqpExecutor) -> String {
    let resp = e.execute(&req(DsqpOperation::Begin, None)).expect("begin");
    resp.data[0]
        .get("transaction_id")
        .and_then(|v| v.as_str())
        .unwrap()
        .to_string()
}

fn row_json(e: &DsqpExecutor, key: i64) -> serde_json::Value {
    e.storage
        .get("tx", key)
        .expect("get")
        .map(|row| {
            let m: serde_json::Map<String, serde_json::Value> = row
                .field_names
                .iter()
                .filter_map(|f| row.get(f).map(|v| (f.clone(), v.to_json_value())))
                .collect();
            Value::Object(m)
        })
        .unwrap_or(Value::Null)
}

// ===== Update 双语义 =====

#[test]
fn txn_update_patch_merges_stored_row() {
    let e = executor();
    as_admin(&e, |e| {
        // 基线行 {id:1, v:100}
        let mut pre = req(DsqpOperation::Insert, None);
        pre.data = json!({"id": 1, "v": 100});
        e.execute(&pre).expect("pre insert");

        // 事务内 PATCH：只改 v
        let txn = begin(e);
        let mut upd = req(DsqpOperation::Update, Some(&txn));
        upd.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        upd.data = json!({"v": 200});
        e.execute(&upd).expect("buffered patch update");
        e.execute(&req(DsqpOperation::Commit, Some(&txn))).expect("commit");

        let row = row_json(e, 1);
        assert_eq!(row["v"], json!(200));
        // PATCH 语义：合并已有值——基线 id 字段保留（🟡-17.24 契约的存储面证据）
        assert_eq!(row["id"], json!(1), "patch 不得丢未提及字段");
    })
}

#[test]
fn txn_update_put_replaces_whole_row() {
    let e = executor();
    as_admin(&e, |e| {
        let mut pre = req(DsqpOperation::Insert, None);
        pre.data = json!({"id": 1, "v": 100});
        e.execute(&pre).expect("pre insert");

        // 事务内 PUT：整行替换语义
        let txn = begin(e);
        let mut upd = req(DsqpOperation::Update, Some(&txn));
        upd.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        upd.update_mode = crate::protocol::UpdateMode::Put;
        upd.data = json!({"id": 1, "v": 300});
        e.execute(&upd).expect("buffered put update");
        e.execute(&req(DsqpOperation::Commit, Some(&txn))).expect("commit");

        let row = row_json(e, 1);
        assert_eq!(row["v"], json!(300));
        assert_eq!(row["id"], json!(1), "put 整行替换以新值为准");
    })
}

#[test]
fn txn_delete_flush_removes_row() {
    let e = executor();
    as_admin(&e, |e| {
        let mut pre = req(DsqpOperation::Insert, None);
        pre.data = json!({"id": 1, "v": 100});
        e.execute(&pre).expect("pre insert");

        let txn = begin(e);
        let mut del = req(DsqpOperation::Delete, Some(&txn));
        del.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        e.execute(&del).expect("buffered delete");
        // 提交前点查：缓冲删除在本事务内可见性由读路径决定，此处只锁提交面
        e.execute(&req(DsqpOperation::Commit, Some(&txn))).expect("commit");
        assert!(
            e.storage.get("tx", 1).unwrap().is_none(),
            "commit 后行必须已删除"
        );
    })
}

// ===== OCC 冲突臂：并发删行（Some→None）=====

#[test]
fn occ_conflict_when_row_deleted_concurrently() {
    let e = executor();
    let storage = e.storage.clone();
    as_admin(&e, |e| {
        let mut pre = req(DsqpOperation::Insert, None);
        pre.data = json!({"id": 1, "v": 100});
        e.execute(&pre).expect("pre insert");

        let txn = begin(e);
        let mut sel = req(DsqpOperation::Select, Some(&txn));
        sel.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        e.execute(&sel).expect("point select into snapshot");

        // 先缓冲 update（行仍在 → pending 落位），再并发删行——顺序反了会
        // 0 行匹配不产生 pending，OCC 校验直接跳过
        let mut upd = req(DsqpOperation::Update, Some(&txn));
        upd.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        upd.data = json!({"v": 300});
        e.execute(&upd).expect("buffered update");

        // 并发方删除该行（快照 Some vs 现 None → 冲突臂）
        storage.delete("tx", 1).expect("concurrent delete");

        let r = e.execute(&req(DsqpOperation::Commit, Some(&txn)));
        let err = r.err().expect("并发删行必须检出 OCC 冲突");
        assert!(
            err.to_string().contains("OCC") || err.to_string().contains("conflict"),
            "{err}"
        );
    })
}

// ===== H5：显式事务 insert 携带 ttl，COMMIT 落盘后补注册 =====

#[test]
fn txn_insert_ttl_registered_after_commit() {
    let e = executor();
    as_admin(&e, |e| {
        let txn = begin(e);
        let mut ins = req(DsqpOperation::Insert, Some(&txn));
        ins.data = json!({"id": 5, "v": 1});
        ins.ttl = Some(3600);
        e.execute(&ins).expect("txn insert with ttl");
        // 缓冲期未注册（语句期语义 → COMMIT 期语义）
        assert!(
            !e.ttl_manager.has_ttl("tx", 5),
            "缓冲期不得提前注册 TTL（H5）"
        );
        e.execute(&req(DsqpOperation::Commit, Some(&txn))).expect("commit");
        assert!(e.ttl_manager.has_ttl("tx", 5), "COMMIT 落盘后必须补注册 TTL");
    })
}

// ===== embed 字段触发辅助索引重建（has_embed 臂）=====

#[test]
fn txn_insert_with_embed_field_rebuilds_aux_index() {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "emb".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "bio".into(),
                field_type: FieldType::String,
                embed: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("emb".into(), entity.clone());
    let _ = e.storage.create_table(&entity);

    as_admin(&e, |e| {
        let txn = begin(e);
        let mut ins = req(DsqpOperation::Insert, Some(&txn));
        ins.table = "emb".into();
        ins.data = json!({"id": 1, "bio": "hello world"});
        e.execute(&ins).expect("txn insert");
        e.execute(&req(DsqpOperation::Commit, Some(&txn))).expect("commit");

        // has_embed=true → needs_index → rebuild_table_indexes → GSI 收尾
        //（gsi_mark_initialized + gsi_update 走通不 panic，行已落盘）
        let row = e.storage.get("emb", 1).unwrap();
        assert!(row.is_some(), "embed 表的行已落盘");
        assert!(
            e.gsi.read().is_table_initialized("emb"),
            "embed 表 COMMIT 后标记索引已初始化"
        );
    })
}

// ===== B76 全口：begin / rollback 侧锁中毒传播 =====

fn poison_lock(lock: &std::sync::RwLock<HashMap<String, std::time::Instant>>) {
    std::thread::scope(|s| {
        s.spawn(|| {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = lock.write().expect("首写不中毒");
                panic!("deliberate poison");
            }));
        });
    });
}

#[test]
fn poisoned_timesheet_begin_propagates_b76() {
    let e = executor();
    let lock = e.txn_start_times();
    poison_lock(lock);
    let r = e.execute_begin(&req(DsqpOperation::Begin, None));
    let err = r.err().expect("中毒锁 begin 必须报 Err（B76）");
    assert!(err.to_string().contains("timetable lock"), "{err}");
}

#[test]
fn poisoned_timesheet_rollback_propagates_b76() {
    let e = executor();
    as_admin(&e, |e| {
        let txn = begin(e);
        let lock = e.txn_start_times();
        poison_lock(lock);
        let r = e.execute(&req(DsqpOperation::Rollback, Some(&txn)));
        let err = r.err().expect("中毒锁 rollback 必须报 Err（B76）");
        assert!(err.to_string().contains("timetable lock"), "{err}");
    })
}

#[test]
fn poisoned_finalized_unknown_commit_propagates() {
    let e = executor();
    as_admin(&e, |e| {
        // 未知事务 + txn_finalized 写锁中毒 → finalized 读分支 map_err 传播
        let lock = e.txn_finalized();
        std::thread::scope(|s| {
            s.spawn(|| {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _guard = lock.write().expect("首写不中毒");
                    panic!("deliberate poison");
                }));
            });
        });
        let r = e.execute(&req(DsqpOperation::Commit, Some("txn_ghost")));
        let err = r.err().expect("中毒 finalized 锁必须报 Err");
        assert!(err.to_string().contains("finalized lock"), "{err}");
    })
}

// ===== plan61 P1.1：隔离级声明落态 + 分级语义 =====

#[test]
fn isolation_level_default_and_set_roundtrip() {
    let e = executor();
    // 默认 RR（与 OCC first-committer-wins 历史语义对齐）
    assert_eq!(e.current_isolation_level(), IsolationLevel::RepeatableRead);
    // SET 落态：合法值改会话默认
    e.set_isolation_level(IsolationLevel::ReadCommitted);
    assert_eq!(e.current_isolation_level(), IsolationLevel::ReadCommitted);
    e.set_isolation_level(IsolationLevel::Serializable);
    assert_eq!(e.current_isolation_level(), IsolationLevel::Serializable);
}

#[test]
fn begin_response_carries_isolation_level() {
    let e = executor();
    e.set_isolation_level(IsolationLevel::ReadCommitted);
    as_admin(&e, |e| {
        let resp = e.execute(&req(DsqpOperation::Begin, None)).expect("begin");
        // plan61 P1.1：begin 响应回显生效隔离级（客户端可确认 SET 已落态）
        let echoed = resp.data[0]
            .get("isolation_level")
            .and_then(|v| v.as_str())
            .expect("begin 响应须携带 isolation_level");
        assert_eq!(echoed, "read committed", "begin 应回显 SET 后的级");
    });
}

#[test]
fn occ_check_skipped_under_read_committed() {
    // 分级行为锚点：RC 下 commit 不跑 first-committer-wins 校验
    // （语句级快照语义）；RR/SR 跑。行为面由 commits_with_occ_check 门控，
    // 此处锁死该分级谓词（commit 路径按它跳过 validate_occ_read_set）。
    let e = executor();
    e.set_isolation_level(IsolationLevel::ReadCommitted);
    assert!(
        !e.current_isolation_level().commits_with_occ_check(),
        "RC 提交应跳 OCC 行级校验"
    );
    e.set_isolation_level(IsolationLevel::RepeatableRead);
    assert!(
        e.current_isolation_level().commits_with_occ_check(),
        "RR 提交应执行 OCC 行级校验"
    );
    e.set_isolation_level(IsolationLevel::Serializable);
    assert!(
        e.current_isolation_level().commits_with_occ_check(),
        "SR 提交应执行 OCC 行级校验（RR 校验 + 非 SSI 注记）"
    );
}

#[test]
fn set_txn_isolation_overrides_session_default() {
    let e = executor();
    let txn = as_admin(&e, |e| begin(e));
    // 会话默认 RR；对指定 txn 覆写为 RC（事务内 SET TRANSACTION 语义）
    e.set_txn_isolation_level(&txn, IsolationLevel::ReadCommitted);
    assert_eq!(
        e.current_isolation_level(),
        IsolationLevel::ReadCommitted,
        "事务内 SET 覆写会话默认（PG 事务内 SET 语义）"
    );
    as_admin(&e, |e| {
        let _ = e.execute(&req(DsqpOperation::Rollback, Some(&txn)));
    });
}
