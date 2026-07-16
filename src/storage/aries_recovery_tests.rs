//! ARIES 恢复测试（W13）
//!
//! 测试覆盖：
//! 1. 基本恢复：提交事务的 Redo + 未提交事务的 Undo
//! 2. CLR 生成与 Undo 链
//! 3. 检查点恢复
//! 4. 混合事务场景
//! 5. WAL 读写一致性

use crate::storage::wal::{
    AriesRecovery, CheckpointDirtyPage, CheckpointTxn, GroupCommitWal, WalConfig, WalEntry,
    WalOpType, WalReader, WalTxnManager, decode_checkpoint, encode_checkpoint,
};
use tempfile::TempDir;

/// 辅助函数：创建 WalEntry
fn entry(
    lsn: u64,
    txn_id: u64,
    prev_lsn: u64,
    op_type: WalOpType,
    table: &str,
    key: i64,
    data: Vec<u8>,
) -> WalEntry {
    WalEntry::new(lsn, txn_id, prev_lsn, op_type, table.to_string(), key, data)
}

#[test]
fn test_aries_basic_redo_undo() {
    // 场景：
    //   T1: Begin(1) → Insert(2) → Commit(5)
    //   T2: Begin(3) → Insert(4)              ← 未提交
    //
    // ARIES: Redo 从 min_rec_lsn 重放所有操作（含未提交）
    //        Undo 回滚未提交事务
    let entries = vec![
        entry(1, 1, 0, WalOpType::Begin, "", 0, vec![]),
        entry(2, 1, 1, WalOpType::Insert, "users", 1, vec![10, 20]),
        entry(3, 2, 0, WalOpType::Begin, "", 0, vec![]),
        entry(4, 2, 3, WalOpType::Insert, "users", 2, vec![30, 40]),
        entry(5, 1, 2, WalOpType::Commit, "", 0, vec![]),
    ];

    let mut recovery = AriesRecovery::new();
    let (redo, undo) = recovery.recover(&entries);

    // ARIES: Redo 重放所有脏页操作（含未提交的 T2 Insert）
    assert_eq!(redo.len(), 2);
    assert!(redo.iter().any(|e| e.lsn == 2 && e.txn_id == 1));
    assert!(redo.iter().any(|e| e.lsn == 4 && e.txn_id == 2));

    // T2 的 Insert 应被 Undo
    assert_eq!(undo.len(), 1);
    assert_eq!(undo[0].txn_id, 2);
    assert_eq!(undo[0].lsn, 4);
}

#[test]
fn test_aries_multiple_operations_per_txn() {
    // T1: Begin → Insert → Update → Delete → Commit
    // T2: Begin → Insert → Update（未提交）
    //
    // ARIES: Redo 重放所有脏页操作（含未提交），Undo 回滚 T2
    let entries = vec![
        entry(1, 1, 0, WalOpType::Begin, "", 0, vec![]),
        entry(2, 1, 1, WalOpType::Insert, "t", 1, vec![1]),
        entry(3, 1, 2, WalOpType::Update, "t", 1, vec![2]),
        entry(4, 2, 0, WalOpType::Begin, "", 0, vec![]),
        entry(5, 2, 4, WalOpType::Insert, "t", 2, vec![3]),
        entry(6, 2, 5, WalOpType::Update, "t", 2, vec![4]),
        entry(7, 1, 3, WalOpType::Delete, "t", 1, vec![]),
        entry(8, 1, 7, WalOpType::Commit, "", 0, vec![]),
    ];

    let mut recovery = AriesRecovery::new();
    let (redo, undo) = recovery.recover(&entries);

    // ARIES: Redo 重放所有脏页操作（T1: 3 ops + T2: 2 ops = 5）
    assert_eq!(redo.len(), 5);
    assert!(redo.iter().any(|e| e.txn_id == 1 && e.lsn == 2)); // T1 Insert
    assert!(redo.iter().any(|e| e.txn_id == 1 && e.lsn == 3)); // T1 Update
    assert!(redo.iter().any(|e| e.txn_id == 2 && e.lsn == 5)); // T2 Insert
    assert!(redo.iter().any(|e| e.txn_id == 2 && e.lsn == 6)); // T2 Update
    assert!(redo.iter().any(|e| e.txn_id == 1 && e.lsn == 7)); // T1 Delete

    // T2: 2 个更新操作应 Undo（逆序：Update 先，Insert 后）
    assert_eq!(undo.len(), 2);
    assert!(undo.iter().all(|e| e.txn_id == 2));
    assert_eq!(undo[0].lsn, 6); // 最新的先回滚
    assert_eq!(undo[1].lsn, 5);
}

#[test]
fn test_aries_clr_generation() {
    let recovery = AriesRecovery::new();

    // 创建 CLR
    let clr = recovery.create_clr(
        100, // lsn
        5,   // txn_id
        42,  // undone_lsn
        "users".to_string(),
        1,             // key
        vec![9, 8, 7], // undo_data
    );

    assert_eq!(clr.op_type, WalOpType::CLR);
    assert_eq!(clr.txn_id, 5);
    assert_eq!(clr.prev_lsn, 42); // 指向被撤销的操作

    // data 格式：[undone_lsn:8][undo_data]
    assert_eq!(clr.data.len(), 8 + 3);
    let stored_undone_lsn = u64::from_le_bytes(clr.data[0..8].try_into().unwrap());
    assert_eq!(stored_undone_lsn, 42);
    assert_eq!(&clr.data[8..], &[9, 8, 7]);
}

#[test]
fn test_aries_checkpoint_handling() {
    // 场景：有检查点的恢复
    // Checkpoint(2) → T1 Begin(3) → Insert(4) → Commit(5)
    // T1 已提交，应被 Redo
    // ARIES: 从 min_redo_lsn 重放所有操作
    let entries = vec![
        entry(2, 0, 0, WalOpType::Checkpoint, "", 0, vec![]),
        entry(3, 1, 0, WalOpType::Begin, "", 0, vec![]),
        entry(4, 1, 3, WalOpType::Insert, "t", 1, vec![42]),
        entry(5, 1, 4, WalOpType::Commit, "", 0, vec![]),
    ];

    let mut recovery = AriesRecovery::new();
    let (redo, undo) = recovery.recover(&entries);

    // ARIES: 从 min_redo_lsn=4 重放 T1 Insert
    assert_eq!(redo.len(), 1);
    assert_eq!(redo[0].lsn, 4);
    assert_eq!(undo.len(), 0);
}

#[test]
fn test_aries_no_active_txns() {
    // 所有事务都已提交，无需 Undo
    // ARIES: Redo 仍然重放所有脏页操作
    let entries = vec![
        entry(1, 1, 0, WalOpType::Begin, "", 0, vec![]),
        entry(2, 1, 1, WalOpType::Insert, "t", 1, vec![1]),
        entry(3, 1, 2, WalOpType::Commit, "", 0, vec![]),
        entry(4, 2, 0, WalOpType::Begin, "", 0, vec![]),
        entry(5, 2, 4, WalOpType::Update, "t", 1, vec![2]),
        entry(6, 2, 5, WalOpType::Commit, "", 0, vec![]),
    ];

    let mut recovery = AriesRecovery::new();
    let (redo, undo) = recovery.recover(&entries);

    // ARIES: Redo 重放所有脏页操作（T1 Insert + T2 Update = 2）
    assert_eq!(redo.len(), 2);
    assert_eq!(undo.len(), 0); // 无需回滚
}

#[test]
fn test_aries_txn_table_state() {
    let entries = vec![
        entry(1, 1, 0, WalOpType::Begin, "", 0, vec![]),
        entry(2, 1, 1, WalOpType::Insert, "t", 1, vec![1]),
        entry(3, 2, 0, WalOpType::Begin, "", 0, vec![]),
        entry(4, 2, 3, WalOpType::Insert, "t", 2, vec![2]),
        entry(5, 1, 2, WalOpType::Commit, "", 0, vec![]),
    ];

    let mut recovery = AriesRecovery::new();
    let (_, _) = recovery.recover(&entries);

    let txn_table = recovery.txn_table();

    // T1 应为 Committed
    let t1 = txn_table.get(&1).unwrap();
    assert_eq!(
        t1.status,
        crate::storage::wal::recovery::TxnStatus::Committed
    );

    // T2 应为 Active（未提交）
    let t2 = txn_table.get(&2).unwrap();
    assert_eq!(t2.status, crate::storage::wal::recovery::TxnStatus::Active);
}

#[test]
fn test_aries_dirty_page_table() {
    let entries = vec![
        entry(1, 1, 0, WalOpType::Begin, "", 0, vec![]),
        entry(2, 1, 1, WalOpType::Insert, "users", 1, vec![1]),
        entry(3, 1, 2, WalOpType::Update, "users", 1, vec![2]),
        entry(4, 1, 3, WalOpType::Insert, "orders", 100, vec![3]),
        entry(5, 1, 4, WalOpType::Commit, "", 0, vec![]),
    ];

    let mut recovery = AriesRecovery::new();
    let (_, _) = recovery.recover(&entries);

    let dirty_pages = recovery.dirty_page_table();

    // 应有 2 个脏页：users:1 和 orders:100
    assert_eq!(dirty_pages.len(), 2);

    let users_page = dirty_pages.get(&("users".to_string(), 1)).unwrap();
    assert_eq!(users_page.recovery_lsn, 2); // 最早修改的 LSN

    let orders_page = dirty_pages.get(&("orders".to_string(), 100)).unwrap();
    assert_eq!(orders_page.recovery_lsn, 4);
}

#[test]
fn test_wal_entry_checksum_integrity() {
    // 验证 WalEntry 校验和计算
    let entry = WalEntry::new(
        42,
        100,
        10,
        WalOpType::Insert,
        "test".to_string(),
        1,
        vec![1, 2, 3, 4, 5],
    );

    assert!(entry.verify_checksum());

    // 篡改数据后应失败
    let mut tampered = entry.clone();
    tampered.data[0] = 99;
    assert!(!tampered.verify_checksum());

    // 篡改 txn_id 后应失败（checksum 包含所有字段）
    let mut tampered2 = entry.clone();
    tampered2.txn_id = 999;
    assert!(!tampered2.verify_checksum());
}

#[test]
fn test_wal_entry_helper_methods() {
    let insert = WalEntry::new(1, 10, 0, WalOpType::Insert, "t".to_string(), 1, vec![]);
    assert!(insert.op_type.is_transactional());
    assert!(insert.op_type.is_update());

    let begin = WalEntry::new(2, 10, 1, WalOpType::Begin, "".to_string(), 0, vec![]);
    assert!(begin.op_type.is_transactional());
    assert!(!begin.op_type.is_update());

    let checkpoint = WalEntry::new(3, 0, 0, WalOpType::Checkpoint, "".to_string(), 0, vec![]);
    assert!(!checkpoint.op_type.is_transactional());
    assert!(!checkpoint.op_type.is_update());

    let commit = WalEntry::new(4, 10, 2, WalOpType::Commit, "".to_string(), 0, vec![]);
    // Commit 是事务控制标记，不是数据操作，不算 transactional
    assert!(!commit.op_type.is_transactional());
    assert!(!commit.op_type.is_update());

    let clr = WalEntry::new(5, 10, 1, WalOpType::CLR, "t".to_string(), 1, vec![]);
    assert!(clr.op_type.is_transactional());
    assert!(clr.op_type.is_update());
}

#[test]
fn test_wal_txn_manager_lifecycle() {
    let dir = TempDir::new().unwrap();
    let config = WalConfig::new(dir.path().join("txn_mgr.wal"));
    let wal = GroupCommitWal::new(config).unwrap();
    let manager = WalTxnManager::new(wal);

    // 开始事务
    let mut ctx = manager.begin_transaction().unwrap();
    let txn_id = ctx.txn_id;
    assert!(txn_id > 0);

    // 写入操作
    let lsn1 = manager
        .write_operation(
            &mut ctx,
            WalOpType::Insert,
            "users".to_string(),
            1,
            vec![10, 20, 30],
        )
        .unwrap();
    assert!(lsn1 > 0);

    let lsn2 = manager
        .write_operation(
            &mut ctx,
            WalOpType::Update,
            "users".to_string(),
            1,
            vec![40, 50, 60],
        )
        .unwrap();
    assert!(lsn2 > lsn1);

    // 提交
    let commit_lsn = manager.commit_transaction(&mut ctx).unwrap();
    assert!(commit_lsn > lsn2);
    assert!(!ctx.active);
}

#[test]
fn test_wal_txn_manager_abort() {
    let dir = TempDir::new().unwrap();
    let config = WalConfig::new(dir.path().join("abort_mgr.wal"));
    let wal = GroupCommitWal::new(config).unwrap();
    let manager = WalTxnManager::new(wal);

    let mut ctx = manager.begin_transaction().unwrap();
    manager
        .write_operation(
            &mut ctx,
            WalOpType::Insert,
            "t".to_string(),
            1,
            vec![1, 2, 3],
        )
        .unwrap();

    // 中止
    let abort_lsn = manager.abort_transaction(&mut ctx).unwrap();
    assert!(abort_lsn > 0);
    assert!(!ctx.active);
}

#[test]
fn test_wal_txn_manager_clr() {
    let dir = TempDir::new().unwrap();
    let config = WalConfig::new(dir.path().join("clr_mgr.wal"));
    let wal = GroupCommitWal::new(config).unwrap();
    let manager = WalTxnManager::new(wal);

    let mut ctx = manager.begin_transaction().unwrap();
    let insert_lsn = manager
        .write_operation(
            &mut ctx,
            WalOpType::Insert,
            "t".to_string(),
            1,
            vec![1, 2, 3],
        )
        .unwrap();

    // 写入 CLR
    let clr_lsn = manager
        .write_clr(
            &mut ctx,
            insert_lsn,
            "t".to_string(),
            1,
            vec![3, 2, 1], // undo_data
        )
        .unwrap();
    assert!(clr_lsn > insert_lsn);
}

#[test]
fn test_wal_reader_aries_format() {
    // 验证 WAL 读取器能正确读取 ARIES 增强格式
    let dir = TempDir::new().unwrap();
    let wal_path = dir.path().join("reader_aries.wal");
    let config = WalConfig::new(&wal_path);
    let wal = GroupCommitWal::new(config).unwrap();
    let manager = WalTxnManager::new(wal);

    // 写入事务
    let mut ctx = manager.begin_transaction().unwrap();
    let txn_id = ctx.txn_id;
    manager
        .write_operation(
            &mut ctx,
            WalOpType::Insert,
            "users".to_string(),
            42,
            vec![10, 20, 30],
        )
        .unwrap();
    manager.commit_transaction(&mut ctx).unwrap();

    // 关闭 WAL
    drop(manager);

    // 读取并验证
    let reader = WalReader::open(&wal_path).unwrap();
    let entries: Vec<_> = reader.collect::<Result<Vec<_>, _>>().unwrap();

    assert_eq!(entries.len(), 3); // Begin + Insert + Commit

    // 验证 Begin
    assert_eq!(entries[0].op_type, WalOpType::Begin);
    assert_eq!(entries[0].txn_id, txn_id);
    assert_eq!(entries[0].prev_lsn, 0);

    // 验证 Insert
    assert_eq!(entries[1].op_type, WalOpType::Insert);
    assert_eq!(entries[1].txn_id, txn_id);
    assert_eq!(entries[1].prev_lsn, entries[0].lsn);
    assert_eq!(entries[1].table, "users");
    assert_eq!(entries[1].key, 42);
    assert_eq!(entries[1].data, vec![10, 20, 30]);

    // 验证 Commit
    assert_eq!(entries[2].op_type, WalOpType::Commit);
    assert_eq!(entries[2].txn_id, txn_id);
    assert_eq!(entries[2].prev_lsn, entries[1].lsn);

    // 验证所有校验和
    for entry in &entries {
        assert!(entry.verify_checksum());
    }
}

#[test]
fn test_aries_complex_scenario() {
    // 复杂场景：多个事务交错，部分提交，部分回滚
    //
    // T1: Begin → Insert(users:1) → Commit
    // T2: Begin → Insert(users:2) → Update(users:2) → [崩溃，未提交]
    // T3: Begin → Delete(users:1) → Commit
    // T4: Begin → Insert(orders:100) → [崩溃，未提交]
    //
    // ARIES: Redo 重放所有脏页操作，Undo 回滚未提交事务
    let entries = vec![
        // T1
        entry(1, 1, 0, WalOpType::Begin, "", 0, vec![]),
        entry(2, 1, 1, WalOpType::Insert, "users", 1, vec![10]),
        entry(3, 1, 2, WalOpType::Commit, "", 0, vec![]),
        // T2
        entry(4, 2, 0, WalOpType::Begin, "", 0, vec![]),
        entry(5, 2, 4, WalOpType::Insert, "users", 2, vec![20]),
        entry(6, 2, 5, WalOpType::Update, "users", 2, vec![30]),
        // T3
        entry(7, 3, 0, WalOpType::Begin, "", 0, vec![]),
        entry(8, 3, 7, WalOpType::Delete, "users", 1, vec![]),
        entry(9, 3, 8, WalOpType::Commit, "", 0, vec![]),
        // T4
        entry(10, 4, 0, WalOpType::Begin, "", 0, vec![]),
        entry(11, 4, 10, WalOpType::Insert, "orders", 100, vec![50]),
    ];

    let mut recovery = AriesRecovery::new();
    let (redo, undo) = recovery.recover(&entries);

    // ARIES: Redo 重放所有脏页操作（T1:Insert + T2:Insert+Update + T3:Delete + T4:Insert = 5）
    assert_eq!(redo.len(), 5);
    assert!(redo.iter().any(|e| e.lsn == 2)); // T1 Insert
    assert!(redo.iter().any(|e| e.lsn == 5)); // T2 Insert
    assert!(redo.iter().any(|e| e.lsn == 6)); // T2 Update
    assert!(redo.iter().any(|e| e.lsn == 8)); // T3 Delete
    assert!(redo.iter().any(|e| e.lsn == 11)); // T4 Insert

    // T2 和 T4 未提交，应 Undo（逆序）
    assert_eq!(undo.len(), 3); // T2:Update(6), T2:Insert(5), T4:Insert(11)
    // 逆序：11 → 6 → 5
    assert_eq!(undo[0].lsn, 11); // T4 最新
    assert_eq!(undo[1].lsn, 6); // T2 Update
    assert_eq!(undo[2].lsn, 5); // T2 Insert
}

#[test]
fn test_wal_txn_manager_prev_lsn_chain() {
    let dir = TempDir::new().unwrap();
    let config = WalConfig::new(dir.path().join("prev_chain.wal"));
    let wal = GroupCommitWal::new(config).unwrap();
    let manager = WalTxnManager::new(wal);

    let mut ctx = manager.begin_transaction().unwrap();
    let begin_lsn = ctx.last_lsn;

    let lsn1 = manager
        .write_operation(&mut ctx, WalOpType::Insert, "t".to_string(), 1, vec![1])
        .unwrap();

    let lsn2 = manager
        .write_operation(&mut ctx, WalOpType::Update, "t".to_string(), 1, vec![2])
        .unwrap();

    let lsn3 = manager
        .write_operation(&mut ctx, WalOpType::Delete, "t".to_string(), 1, vec![])
        .unwrap();

    // 验证链式关系
    assert!(lsn1 > begin_lsn);
    assert!(lsn2 > lsn1);
    assert!(lsn3 > lsn2);

    // 通过 WAL 读取验证 prev_lsn
    drop(manager);

    let reader = WalReader::open(&dir.path().join("prev_chain.wal")).unwrap();
    let entries: Vec<_> = reader.collect::<Result<Vec<_>, _>>().unwrap();

    // Begin → Insert → Update → Delete
    assert_eq!(entries[0].prev_lsn, 0); // Begin: 无前驱
    assert_eq!(entries[1].prev_lsn, entries[0].lsn); // Insert: prev = Begin
    assert_eq!(entries[2].prev_lsn, entries[1].lsn); // Update: prev = Insert
    assert_eq!(entries[3].prev_lsn, entries[2].lsn); // Delete: prev = Update
}

// ============================================================================
// Fuzzy Checkpoint（W13 子任务 2）
// ============================================================================

/// Fuzzy Checkpoint 内嵌脏页快照应让 Redo 回扫检查点之前的日志。
///
/// 场景：
///   T1 Begin(1) → Insert(2) [脏页 (t,1)] → Checkpoint(3)
///     [内嵌 T1 active(last_lsn=2) + 脏页 (t,1) recovery_lsn=2]
///   → Insert(4) [脏页 (t,2)] → Commit(5)
///
/// Analysis 从 Checkpoint(3) 开始：种子化事务表/脏页表，再前向扫描 Insert(4)、Commit(5)。
/// min_redo_lsn = min(2, 4) = 2 → Redo 回扫到检查点之前的 Insert(2)。
#[test]
fn test_fuzzy_checkpoint_seeds_dirty_page_for_redo() {
    let cp_data = encode_checkpoint(
        &[CheckpointTxn {
            txn_id: 1,
            last_lsn: 2,
        }],
        &[CheckpointDirtyPage {
            table: "t".to_string(),
            key: 1,
            recovery_lsn: 2,
        }],
    );
    let entries = vec![
        entry(1, 1, 0, WalOpType::Begin, "", 0, vec![]),
        entry(2, 1, 1, WalOpType::Insert, "t", 1, vec![10]),
        entry(3, 0, 0, WalOpType::Checkpoint, "", 0, cp_data),
        entry(4, 1, 2, WalOpType::Insert, "t", 2, vec![20]),
        entry(5, 1, 4, WalOpType::Commit, "", 0, vec![]),
    ];

    let mut recovery = AriesRecovery::new();
    let (redo, undo) = recovery.recover(&entries);

    // Redo 回扫检查点之前的 Insert(2)（脏页 recovery_lsn=2）+ 检查点后的 Insert(4)
    assert_eq!(redo.len(), 2);
    assert!(redo.iter().any(|e| e.lsn == 2));
    assert!(redo.iter().any(|e| e.lsn == 4));
    // T1 已提交 → 无 Undo
    assert_eq!(undo.len(), 0);
    // Analysis 从检查点种子化事务表（T1 即便 Begin 在检查点之前也被识别）
    assert_eq!(recovery.txn_table().len(), 1);
}

/// Fuzzy Checkpoint 内嵌的活跃事务（检查点后未提交）应被 Undo 回滚。
///
/// 场景：
///   T2 Begin(1) → Insert(2) → Checkpoint(3)
///     [内嵌 T2 active(last_lsn=2) + 脏页 (t,5) recovery_lsn=2]
///   （崩溃，T2 未提交）
#[test]
fn test_fuzzy_checkpoint_active_txn_is_rolled_back() {
    let cp_data = encode_checkpoint(
        &[CheckpointTxn {
            txn_id: 2,
            last_lsn: 2,
        }],
        &[CheckpointDirtyPage {
            table: "t".to_string(),
            key: 5,
            recovery_lsn: 2,
        }],
    );
    let entries = vec![
        entry(1, 2, 0, WalOpType::Begin, "", 0, vec![]),
        entry(2, 2, 1, WalOpType::Insert, "t", 5, vec![99]),
        entry(3, 0, 0, WalOpType::Checkpoint, "", 0, cp_data),
    ];

    let mut recovery = AriesRecovery::new();
    let (redo, undo) = recovery.recover(&entries);

    // 脏页 (t,5) recovery_lsn=2（仅来自检查点快照）→ Redo Insert(2)
    assert_eq!(redo.len(), 1);
    assert_eq!(redo[0].lsn, 2);
    // T2 检查点时活跃、之后未提交 → Insert(2) 被 Undo
    assert_eq!(undo.len(), 1);
    assert_eq!(undo[0].lsn, 2);
}

/// WalTxnManager.checkpoint_fuzzy 写入的检查点能通过 WalReader 读回并解码，
/// payload 与写入一致（端到端 roundtrip）。
#[test]
fn test_wal_txn_manager_checkpoint_fuzzy_roundtrip() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("fuzzy.wal");
    let config = WalConfig::new(&path);
    let wal = GroupCommitWal::new(config).unwrap();
    let manager = WalTxnManager::new(wal);

    let active = vec![CheckpointTxn {
        txn_id: 7,
        last_lsn: 100,
    }];
    let dirty = vec![
        CheckpointDirtyPage {
            table: "users".to_string(),
            key: 1,
            recovery_lsn: 50,
        },
        CheckpointDirtyPage {
            table: "orders".to_string(),
            key: -3,
            recovery_lsn: 80,
        },
    ];
    manager.checkpoint_fuzzy(&active, &dirty).unwrap();
    drop(manager);

    let reader = WalReader::open(&path).unwrap();
    let entries: Vec<_> = reader.collect::<Result<Vec<_>, _>>().unwrap();
    assert_eq!(entries.len(), 1);
    let cp = &entries[0];
    assert_eq!(cp.op_type, WalOpType::Checkpoint);
    let (act, dpg) = decode_checkpoint(&cp.data).expect("payload 应可解码");
    assert_eq!(act, active);
    assert_eq!(dpg, dirty);
}
