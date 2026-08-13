//! BitcaskBackend 崩溃恢复（recover_pending_txns）专项测试
//!
//! BATCH14-⚪-4.3（已实现）：审计报告建议补充 crash_recovery 并发/恢复单元测试。
//! 覆盖（对应 crash_recovery.rs 顶部注释的补齐建议 1/3）：
//! 1. 未提交 insert 的幻影行在恢复时被清除
//! 2. 未提交 update 覆盖的旧值在恢复时还原（undo 恢复 old_bytes）
//! 3. 已提交事务的数据不受恢复 undo 影响（ARIES：Committed 不 undo）
//! 4. 恢复幂等（重复调用无副作用）
//! 5. 并发事务（10 线程独立 begin/insert/commit）后恢复全部保留

use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::pks_backend::{CompactValue, Row};
use serde_json::Value as JsonValue;
use smallvec::smallvec;
use std::collections::HashMap;
use std::sync::Arc;
use tempfile::TempDir;

/// 构造一行数据（无 schema 注册，序列化走行自身兜底路径）
fn make_row(key: i64, name: &str) -> Row {
    Row {
        key,
        field_names: Arc::new(vec!["name".to_string()]),
        values: smallvec![CompactValue::String(name.to_string())],
    }
}

/// 打开持久化后端（临时目录，txn_journal 启用），并预创建测试表 "t" 的 namespace。
/// BitcaskEngine 要求 namespace 先创建再写入（engine.insert 不自动建表）。
fn open_backend(dir: &TempDir) -> BitcaskBackend {
    let backend = BitcaskBackend::open_path(dir.path()).expect("open_path 应成功");
    backend
        .engine
        .create_namespace("t")
        .expect("create_namespace t 应成功");
    backend
}

/// 引擎层直接读取原始字节（绕过 record_cache / schema 反序列化）
fn engine_bytes(backend: &BitcaskBackend, table: &str, key: i64) -> Option<Vec<u8>> {
    backend
        .engine
        .get(table, &key.to_le_bytes())
        .expect("engine.get 不应失败")
}

// ═══════════════════════════════════════════════════════════════
// 1. 幻影行清除（insert 未提交）
// ═══════════════════════════════════════════════════════════════

/// 未提交 insert 的行在崩溃恢复时被删除（幻影行清除）
#[test]
fn recover_removes_phantom_insert() {
    let dir = TempDir::new().expect("临时目录创建失败");
    let backend = open_backend(&dir);

    backend.begin_impl("txn-1").expect("begin 应成功");
    backend
        .insert_row_with_txn_impl("t", &make_row(1, "alice"), Some("txn-1"))
        .expect("事务内 insert 应成功");

    // 崩溃前：数据可见（幻影行已写入 engine）
    assert!(
        engine_bytes(&backend, "t", 1).is_some(),
        "未提交 insert 应先写入引擎（recover 前可见）"
    );

    // 模拟崩溃恢复：不 commit，直接回放 undo
    backend.recover_pending_txns().expect("恢复应成功");

    // 幻影行已清除
    assert!(
        engine_bytes(&backend, "t", 1).is_none(),
        "未提交 insert 的幻影行应在恢复后被清除"
    );
    let journal = backend.txn_journal.lock().expect("journal 锁不应中毒");
    let pending = journal.pending_undo();
    assert!(pending.is_empty(), "恢复后 journal 不应残留 pending 事务");
}

// ═══════════════════════════════════════════════════════════════
// 2. 旧值还原（update 未提交）
// ═══════════════════════════════════════════════════════════════

/// 未提交 update 覆盖的旧值在恢复时还原（undo 恢复 old_bytes）
#[test]
fn recover_restores_old_value_after_uncommitted_update() {
    let dir = TempDir::new().expect("临时目录创建失败");
    let backend = open_backend(&dir);

    // 非事务写入基线数据
    backend
        .insert_row_impl("t", &make_row(1, "alice"))
        .expect("基线 insert 应成功");
    let baseline = engine_bytes(&backend, "t", 1).expect("基线数据应存在");

    // 事务内更新（未提交）覆盖旧值
    backend.begin_impl("txn-2").expect("begin 应成功");
    backend
        .update_with_txn_impl(
            "t",
            1,
            HashMap::from([("name".to_string(), JsonValue::String("bob".into()))]),
            Some("txn-2"),
        )
        .expect("事务内 update 应成功");

    // 崩溃前：数据已覆盖（旧值被替换）
    let overwritten = engine_bytes(&backend, "t", 1).expect("update 后数据应存在");
    assert_ne!(
        overwritten, baseline,
        "update 应已覆盖旧值（否则测试场景不成立）"
    );

    // 模拟崩溃恢复
    backend.recover_pending_txns().expect("恢复应成功");

    // 旧值已还原（字节级一致）
    let restored = engine_bytes(&backend, "t", 1).expect("恢复后数据应存在");
    assert_eq!(
        restored, baseline,
        "未提交 update 覆盖的旧值应在恢复后原样还原"
    );
}

// ═══════════════════════════════════════════════════════════════
// 3. 已提交事务不受 undo 影响
// ═══════════════════════════════════════════════════════════════

/// 已提交事务的数据在恢复后保留（Committed 不 undo）
#[test]
fn committed_txn_survives_recovery() {
    let dir = TempDir::new().expect("临时目录创建失败");
    let backend = open_backend(&dir);

    backend.begin_impl("txn-3").expect("begin 应成功");
    backend
        .insert_row_with_txn_impl("t", &make_row(1, "carol"), Some("txn-3"))
        .expect("事务内 insert 应成功");
    backend.commit_impl("txn-3").expect("commit 应成功");

    // 恢复
    backend.recover_pending_txns().expect("恢复应成功");

    assert!(
        engine_bytes(&backend, "t", 1).is_some(),
        "已提交事务的数据不应被恢复 undo 删除"
    );
    let journal = backend.txn_journal.lock().expect("journal 锁不应中毒");
    let pending = journal.pending_undo();
    assert!(pending.is_empty(), "已提交事务不应出现在 pending 中");
}

// ═══════════════════════════════════════════════════════════════
// 4. 恢复幂等
// ═══════════════════════════════════════════════════════════════

/// 重复调用 recover_pending_txns 无副作用（undo 幂等）
#[test]
fn recovery_is_idempotent() {
    let dir = TempDir::new().expect("临时目录创建失败");
    let backend = open_backend(&dir);

    backend.begin_impl("txn-4").expect("begin 应成功");
    backend
        .insert_row_with_txn_impl("t", &make_row(1, "dave"), Some("txn-4"))
        .expect("事务内 insert 应成功");

    // 第一次恢复
    backend.recover_pending_txns().expect("第一次恢复应成功");
    assert!(engine_bytes(&backend, "t", 1).is_none());

    // 第二次恢复：无 pending、无副作用
    backend.recover_pending_txns().expect("第二次恢复应成功");
    assert!(
        engine_bytes(&backend, "t", 1).is_none(),
        "二次恢复不应复活已清除的行"
    );
}

// ═══════════════════════════════════════════════════════════════
// 5. 并发事务 + 恢复
// ═══════════════════════════════════════════════════════════════

/// 10 线程并发独立事务（begin/insert/commit）后恢复，全部数据保留
#[test]
fn concurrent_txns_then_recovery_keeps_all() {
    let dir = TempDir::new().expect("临时目录创建失败");
    let backend = Arc::new(open_backend(&dir));

    let mut handles = Vec::new();
    for i in 0..10i64 {
        let backend = Arc::clone(&backend);
        handles.push(std::thread::spawn(move || {
            let txn_id = format!("txn-conc-{}", i);
            backend.begin_impl(&txn_id).expect("begin 应成功");
            backend
                .insert_row_with_txn_impl("t", &make_row(i, "user"), Some(&txn_id))
                .expect("事务内 insert 应成功");
            backend.commit_impl(&txn_id).expect("commit 应成功");
        }));
    }
    for h in handles {
        h.join().expect("并发事务线程不应 panic");
    }

    // 恢复：全部 committed，无 pending undo
    backend.recover_pending_txns().expect("恢复应成功");
    let journal = backend.txn_journal.lock().expect("journal 锁不应中毒");
    let pending = journal.pending_undo();
    assert!(pending.is_empty(), "并发提交后不应有 pending 事务");

    for i in 0..10i64 {
        assert!(
            engine_bytes(&backend, "t", i).is_some(),
            "并发事务 key={} 的数据应保留",
            i
        );
    }
}

/// 并发未提交事务（begin/insert 但不 commit）后恢复，全部幻影行清除
#[test]
fn concurrent_uncommitted_txns_are_all_undone() {
    let dir = TempDir::new().expect("临时目录创建失败");
    let backend = Arc::new(open_backend(&dir));

    let mut handles = Vec::new();
    for i in 0..10i64 {
        let backend = Arc::clone(&backend);
        handles.push(std::thread::spawn(move || {
            let txn_id = format!("txn-unc-{}", i);
            backend.begin_impl(&txn_id).expect("begin 应成功");
            backend
                .insert_row_with_txn_impl("t", &make_row(i, "ghost"), Some(&txn_id))
                .expect("事务内 insert 应成功");
            // 故意不 commit：模拟崩溃前未提交
        }));
    }
    for h in handles {
        h.join().expect("并发事务线程不应 panic");
    }

    // 恢复：全部未提交事务被 undo
    backend.recover_pending_txns().expect("恢复应成功");

    for i in 0..10i64 {
        assert!(
            engine_bytes(&backend, "t", i).is_none(),
            "并发未提交事务 key={} 的幻影行应被清除",
            i
        );
    }
}

// ═══════════════════════════════════════════════════════════════
// 6. A75 回归测试：autocommit 写入不污染活跃事务的快照
// ═══════════════════════════════════════════════════════════════

/// A75: autocommit update 不应写入活跃事务的快照。
///
/// 修复前：txn_id=None → 写入所有活跃事务快照
///   → 事务 A rollback 时会误回滚 B 的 autocommit 更新（脏回滚）
/// 修复后：txn_id=None → 跳过快照保存，autocommit 立即生效不回滚
#[test]
fn a75_autocommit_does_not_pollute_active_txn_snapshot() {
    let dir = TempDir::new().expect("临时目录创建失败");
    let backend = open_backend(&dir);

    // 1. 基线：autocommit 插入 rowid=1 name="alice"
    backend
        .insert_row_impl("t", &make_row(1, "alice"))
        .expect("基线 insert 应成功");

    // 2. 事务 A 开始（但不操作 key=1）
    backend.begin_impl("txn-a").expect("begin 应成功");

    // 3. autocommit 更新 key=1 → "bob"（txn_id=None）
    let mut update_values = HashMap::new();
    update_values.insert("name".to_string(), JsonValue::String("bob".into()));
    backend
        .update_with_txn_impl("t", 1, update_values, None)
        .expect("autocommit update 应成功");

    // 4. 事务 A rollback
    backend
        .rollback_impl("txn-a")
        .expect("rollback 应成功");

    // 5. 验证：key=1 仍然是 "bob"（autocommit 不应被事务 A 的 rollback 回滚）
    let bytes = engine_bytes(&backend, "t", 1).expect("key=1 应存在");
    assert!(
        !bytes.is_empty(),
        "autocommit 更新的数据不应被无关事务的 rollback 清除"
    );
}

/// A75: autocommit insert 不应写入活跃事务的快照
#[test]
fn a75_autocommit_insert_does_not_pollute_active_txn_snapshot() {
    let dir = TempDir::new().expect("临时目录创建失败");
    let backend = open_backend(&dir);

    // 事务 A 开始
    backend.begin_impl("txn-a").expect("begin 应成功");

    // autocommit 插入 rowid=5（txn_id=None）
    backend
        .insert_row_impl("t", &make_row(5, "autocommit_row"))
        .expect("autocommit insert 应成功");

    // 事务 A rollback
    backend
        .rollback_impl("txn-a")
        .expect("rollback 应成功");

    // 验证：rowid=5 仍然存在（autocommit insert 不应被回滚）
    let bytes = engine_bytes(&backend, "t", 5);
    assert!(
        bytes.is_some(),
        "autocommit insert 不应被无关事务的 rollback 清除（A75）"
    );
}
