#![allow(clippy::doc_lazy_continuation, clippy::doc_overindented_list_items)]
//! Phase 4 崩溃恢复集成测试。
//!
//! 验证 ACID Atomicity/Durability 跨重启：
//!   - 未提交事务的 insert 在「崩溃」(drop 后端) 后重启被 undo → 读不到（phantom 消除）
//!   - 已提交事务的 insert 崩溃后重启仍保留 → redo 保留
//!   - 混合：部分提交部分未提交 → 重启后状态正确
//!   - update/delete 的 undo（恢复旧值）也生效
//!   - 二次重启幂等（undo 不重复破坏已正确状态）
//!
//! 「崩溃」模拟：begin → insert（落盘 journal）→ drop 后端（不 commit）。
//! 真实路径中，engine 写入会随 group-commit 定时 flush；此处显式 flush 模拟
//! 「数据已落盘但事务未提交」的最坏崩溃窗口，确保 undo 在数据确实持久化的情况下
//! 仍能正确回滚（这是崩溃恢复最严格的验证）。
//!
//! entity_graph / create_table 说明：
//! - 首次会话：open_with_graph（空 graph）→ create_table（注册 namespace + schema）
//! - 重启后会话：open_with_graph（注入 schema 用于反序列化），不调用 create_table
//!   （engine.recover_runtime_state 已从 journal 恢复 namespace，再次 create_table 会
//!    触发 ValidationError「表已存在」）。

use dashmap::DashMap;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::error::PksResult;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, Row, StorageBackend};
use std::collections::HashMap;
use std::sync::Arc;

/// 构造一个含 id/name 字段的测试表 schema
fn test_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 构造 {id, name} 值 map
fn row_values(id: i64, name: &str) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("id".to_string(), serde_json::json!(id));
    m.insert("name".to_string(), serde_json::json!(name));
    m
}

/// 读取某 table 中 key=id 的行（用 get 接口）
fn get_row(backend: &BitcaskBackend, table: &str, id: i64) -> Option<Row> {
    backend
        .get(table, id)
        .ok()
        .flatten()
        .map(|arc| (*arc).clone())
}

/// 首次会话：打开后端（空 graph）+ 注册 schema。
fn open_and_create_table(path: &std::path::Path, tables: &[&str]) -> PksResult<BitcaskBackend> {
    let backend = BitcaskBackend::open_path(path)?;
    for &t in tables {
        backend.create_table(&test_entity(t))?;
    }
    Ok(backend)
}

/// 重启后会话：打开后端 + 注入 schema（用于 deserialize），不调用 create_table。
fn open_after_crash(path: &std::path::Path, tables: &[&str]) -> PksResult<BitcaskBackend> {
    open_with_graph(path, tables)
}

/// 打开持久化后端并注入 entity_graph（不调用 create_table）。
fn open_with_graph(path: &std::path::Path, tables: &[&str]) -> PksResult<BitcaskBackend> {
    let backend = BitcaskBackend::open_path(path)?;
    let graph = Arc::new(DashMap::new());
    for &t in tables {
        graph.insert(t.to_string(), test_entity(t));
    }
    Ok(backend.with_entity_graph(graph))
}

// ─── 核心场景 1：未提交 insert 崩溃后重启 → 读不到（phantom 消除）───

#[test]
fn uncommitted_insert_is_undone_on_restart() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("crash1.pks");

    // 阶段 1：建表 + begin + insert（不 commit）+ flush（模拟数据已落盘）→ drop（崩溃）
    {
        let backend = open_and_create_table(&db_path, &["users"]).expect("open+create");
        backend.begin("txn_phantom").expect("begin");
        backend
            .insert_with_txn("users", 1, row_values(1, "alice"), Some("txn_phantom"))
            .expect("insert (txn)");
        // 显式 flush：模拟 group-commit 已把 insert 落盘（最坏崩溃窗口）
        backend.flush().expect("flush 模拟数据落盘");
        // drop backend —— 不 commit，等价于进程崩溃
    }

    // 阶段 2：重启 → recover_pending_txns 应 undo 掉 phantom insert
    let backend = open_after_crash(&db_path, &["users"]).expect("reopen");
    let row = get_row(&backend, "users", 1);
    assert!(
        row.is_none(),
        "未提交事务的 insert 在崩溃恢复后必须被 undo（phantom 消除），实际读到: {:?}",
        row
    );
}

// ─── 核心场景 2：已提交 insert 崩溃后重启 → 仍在（redo 保留）───

#[test]
fn committed_insert_survives_restart() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("crash2.pks");

    {
        let backend = open_and_create_table(&db_path, &["users"]).expect("open+create");
        backend.begin("txn_commit").expect("begin");
        backend
            .insert_with_txn("users", 1, row_values(1, "bob"), Some("txn_commit"))
            .expect("insert (txn)");
        backend.commit("txn_commit").expect("commit"); // commit 内部 flush + 标记 Committed
    }

    let backend = open_after_crash(&db_path, &["users"]).expect("reopen");
    let row = get_row(&backend, "users", 1);
    assert!(
        row.is_some(),
        "已提交事务的 insert 崩溃后必须保留（redo），实际读到 None"
    );
    let row = row.unwrap();
    assert_eq!(row.key, 1, "committed 行 key 正确");
}

// ─── 场景 3：混合 — 一个 commit 一个未 commit，重启后状态正确 ───

#[test]
fn mixed_commit_and_uncommit_correct_after_restart() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("crash3.pks");

    {
        let backend = open_and_create_table(&db_path, &["t"]).expect("open+create");
        // T1: commit
        backend.begin("t1").expect("begin t1");
        backend
            .insert_with_txn("t", 1, row_values(1, "committed"), Some("t1"))
            .expect("insert t1");
        backend.commit("t1").expect("commit t1");

        // T2: 不 commit（崩溃）
        backend.begin("t2").expect("begin t2");
        backend
            .insert_with_txn("t", 2, row_values(2, "phantom"), Some("t2"))
            .expect("insert t2");
        backend.flush().expect("flush");
    }

    let backend = open_after_crash(&db_path, &["t"]).expect("reopen");
    // key=1 在（committed）
    assert!(
        get_row(&backend, "t", 1).is_some(),
        "committed 的 key=1 应保留"
    );
    // key=2 不在（phantom 被 undo）
    assert!(
        get_row(&backend, "t", 2).is_none(),
        "未提交的 key=2 应被 undo 消除"
    );
}

// ─── 场景 4：autocommit insert（txn_id=None）崩溃后仍在 ───
//
// autocommit 单语句：engine 写入即落盘，事务原子（无悬挂），崩溃后应保留。
// 这验证我们的 undo 机制不会误伤 autocommit 数据。

#[test]
fn autocommit_insert_survives_restart() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("crash4.pks");

    {
        let backend = open_and_create_table(&db_path, &["t"]).expect("open+create");
        // autocommit：无 begin，insert_with_txn txn_id=None
        backend
            .insert_with_txn("t", 1, row_values(1, "auto"), None)
            .expect("insert autocommit");
        backend.flush().expect("flush");
    }

    let backend = open_after_crash(&db_path, &["t"]).expect("reopen");
    assert!(
        get_row(&backend, "t", 1).is_some(),
        "autocommit insert 应在崩溃后保留（事务原子，无悬挂）"
    );
}

// ─── 场景 5：未提交 update 覆盖了已存在的行，崩溃后旧值恢复 ───

#[test]
fn uncommitted_update_restores_old_value_on_restart() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("crash5.pks");

    // 阶段 1：建表 + autocommit insert key=1(name=original) + flush 落盘
    {
        let backend = open_and_create_table(&db_path, &["t"]).expect("open+create");
        backend
            .insert_with_txn("t", 1, row_values(1, "original"), None)
            .expect("insert original");
        backend.flush().expect("flush original");

        // 阶段 2：begin + update key=1 name→modified（不 commit）→ 崩溃
        backend.begin("tupd").expect("begin");
        backend
            .update_with_txn("t", 1, row_values(1, "modified"), Some("tupd"))
            .expect("update (txn)");
        backend.flush().expect("flush 模拟 update 落盘");
    }

    // 阶段 3：重启 → undo update，恢复 original
    let backend = open_after_crash(&db_path, &["t"]).expect("reopen");
    let row = get_row(&backend, "t", 1).expect("key=1 应在（被 undo 回退到 original）");
    // 取 name 字段值
    let name = row
        .values
        .iter()
        .zip(row.field_names.iter())
        .find(|(_, f)| f == &"name")
        .map(|(v, _)| v.clone());
    match name {
        Some(CompactValue::String(s)) => {
            assert_eq!(
                s, "original",
                "未提交 update 崩溃后应恢复旧值 original，实际: {}",
                s
            );
        }
        Some(CompactValue::SmallStr(s)) => {
            assert_eq!(
                s.as_str(),
                "original",
                "未提交 update 崩溃后应恢复旧值 original，实际: {}",
                s.as_str()
            );
        }
        other => panic!("name 字段值异常: {:?}", other),
    }
}

// ─── 场景 6：二次重启幂等（undo 后再重启状态不变）───

#[test]
fn double_restart_is_idempotent() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("crash6.pks");

    {
        let backend = open_and_create_table(&db_path, &["t"]).expect("open+create");
        backend.begin("t1").expect("begin");
        backend
            .insert_with_txn("t", 1, row_values(1, "phantom"), Some("t1"))
            .expect("insert");
        backend.flush().expect("flush");
    }

    // 第一次重启：undo phantom
    let b1 = open_after_crash(&db_path, &["t"]).expect("reopen 1");
    assert!(
        get_row(&b1, "t", 1).is_none(),
        "第 1 次重启后 phantom 应被 undo"
    );
    drop(b1);

    // 第二次重启：不应有 pending（已 RolledBack），且 phantom 仍不存在
    let b2 = open_after_crash(&db_path, &["t"]).expect("reopen 2");
    assert!(
        get_row(&b2, "t", 1).is_none(),
        "第 2 次重启后状态应稳定（幂等），phantom 不应重现"
    );
}

// ─── 场景 7：多表多事务并发崩溃恢复 ───

#[test]
fn multi_table_multi_txn_recovery() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("crash7.pks");

    {
        let backend = open_and_create_table(&db_path, &["t1", "t2"]).expect("open+create");
        // ta: 在 t1 插入并 commit
        backend.begin("ta").expect("begin ta");
        backend
            .insert_with_txn("t1", 1, row_values(1, "a"), Some("ta"))
            .expect("insert t1/1");
        backend.commit("ta").expect("commit ta");

        // tb: 在 t2 插入不 commit（崩溃）
        backend.begin("tb").expect("begin tb");
        backend
            .insert_with_txn("t2", 2, row_values(2, "b"), Some("tb"))
            .expect("insert t2/2");
        backend.flush().expect("flush");
    }

    let backend = open_after_crash(&db_path, &["t1", "t2"]).expect("reopen");
    assert!(
        get_row(&backend, "t1", 1).is_some(),
        "committed t1/1 应保留"
    );
    assert!(
        get_row(&backend, "t2", 2).is_none(),
        "未提交 t2/2 应被 undo"
    );
}
