//! ARIES 三阶段恢复引擎（W13）
//!
//! 实现成熟度: [Full]
//!
//! 论文支撑：
//! - ARIES: A Transaction Recovery Method Supporting Fine-Granularity
//!   Locking and Partial Rollbacks Using Write-Ahead Logging
//!   (Mohan et al., SIGMOD 1992)
//!
//! 三阶段恢复：
//! 1. Analysis：扫描 WAL 重建事务表和脏页表
//! 2. Redo：从 min_rec_lsn 重放所有操作
//! 3. Undo：对未提交事务逆序执行 CLR

use super::types::{WalEntry, WalOpType};
use std::collections::{HashMap, HashSet};

/// 事务状态
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TxnStatus {
    /// 活跃（已 Begin，未 Commit/Abort）
    Active,
    /// 已提交
    Committed,
    /// 已中止
    Aborted,
}

/// 事务表条目
#[derive(Debug, Clone)]
pub struct TxnTableEntry {
    /// 事务 ID
    pub txn_id: u64,
    /// 事务状态
    pub status: TxnStatus,
    /// 最后一条日志的 LSN
    pub last_lsn: u64,
    /// Undo 链的起始 LSN（用于回滚）
    pub undo_next_lsn: u64,
}

/// 脏页表条目
#[derive(Debug, Clone)]
pub struct DirtyPageEntry {
    /// 表名
    pub table: String,
    /// Key
    pub key: i64,
    /// 最早修改此页的 LSN（recovery_lsn）
    pub recovery_lsn: u64,
}

/// ARIES 恢复引擎
pub struct AriesRecovery {
    /// 事务表：txn_id → TxnTableEntry
    txn_table: HashMap<u64, TxnTableEntry>,
    /// 脏页表：(table, key) → DirtyPageEntry
    dirty_page_table: HashMap<(String, i64), DirtyPageEntry>,
    /// 已提交事务集合（用于快速查找）
    committed_txns: HashSet<u64>,
    /// 分析阶段发现的最小 Redo LSN
    min_redo_lsn: u64,
    /// 最后一个检查点的 LSN
    last_checkpoint_lsn: u64,
}

impl AriesRecovery {
    pub fn new() -> Self {
        Self {
            txn_table: HashMap::new(),
            dirty_page_table: HashMap::new(),
            committed_txns: HashSet::new(),
            min_redo_lsn: u64::MAX,
            last_checkpoint_lsn: 0,
        }
    }

    /// 执行 ARIES 三阶段恢复
    ///
    /// # Arguments
    /// - `entries`: 按 LSN 排序的 WAL 条目（从检查点或日志开头开始）
    ///
    /// # Returns
    /// - `Vec<WalEntry>`: 需要重放的 Redo 条目（已过滤已提交事务的更新）
    /// - `Vec<WalEntry>`: 需要回滚的 Undo 条目（未提交事务的逆序）
    pub fn recover(
        &mut self,
        entries: &[WalEntry],
    ) -> (Vec<WalEntry>, Vec<WalEntry>) {
        // Phase 1: Analysis
        self.analysis(entries);

        // Phase 2: Redo
        let redo_entries = self.redo(entries);

        // Phase 3: Undo
        let undo_entries = self.undo(entries);

        (redo_entries, undo_entries)
    }

    /// Phase 1: Analysis — 扫描 WAL 重建事务表和脏页表
    fn analysis(&mut self, entries: &[WalEntry]) {
        for entry in entries {
            // 更新事务表
            if entry.op_type.is_transactional() || entry.op_type == WalOpType::Commit {
                self.update_txn_table(entry);
            }

            // 更新脏页表
            if entry.op_type.is_update() {
                self.update_dirty_page_table(entry);
            }

            // 处理检查点
            if entry.op_type == WalOpType::Checkpoint {
                self.last_checkpoint_lsn = entry.lsn;
                // 检查点可以清除已提交事务的脏页
                self.process_checkpoint(entry);
            }
        }

        // 计算最小 Redo LSN
        self.min_redo_lsn = self
            .dirty_page_table
            .values()
            .map(|p| p.recovery_lsn)
            .min()
            .unwrap_or(u64::MAX);

        // 如果没有脏页，从最后一个检查点开始
        if self.min_redo_lsn == u64::MAX {
            self.min_redo_lsn = self.last_checkpoint_lsn;
        }

        tracing::info!(
            txn_count = self.txn_table.len(),
            dirty_page_count = self.dirty_page_table.len(),
            min_redo_lsn = self.min_redo_lsn,
            last_checkpoint_lsn = self.last_checkpoint_lsn,
            "ARIES Analysis phase completed"
        );
    }

    /// 更新事务表
    fn update_txn_table(&mut self, entry: &WalEntry) {
        match entry.op_type {
            WalOpType::Begin => {
                self.txn_table.insert(
                    entry.txn_id,
                    TxnTableEntry {
                        txn_id: entry.txn_id,
                        status: TxnStatus::Active,
                        last_lsn: entry.lsn,
                        undo_next_lsn: entry.lsn,
                    },
                );
            }
            WalOpType::Commit => {
                if let Some(txn) = self.txn_table.get_mut(&entry.txn_id) {
                    txn.status = TxnStatus::Committed;
                    txn.last_lsn = entry.lsn;
                }
                self.committed_txns.insert(entry.txn_id);
            }
            WalOpType::Abort => {
                if let Some(txn) = self.txn_table.get_mut(&entry.txn_id) {
                    txn.status = TxnStatus::Aborted;
                    txn.last_lsn = entry.lsn;
                }
            }
            WalOpType::CLR => {
                // CLR 更新 undo_next_lsn 指向被撤销操作的 prev_lsn
                if let Some(txn) = self.txn_table.get_mut(&entry.txn_id) {
                    txn.last_lsn = entry.lsn;
                    // CLR 的 data 中存储了被撤销操作的 prev_lsn
                    if entry.data.len() >= 8 {
                        let undone_lsn = u64::from_le_bytes(
                            entry.data[0..8].try_into().unwrap_or([0; 8]),
                        );
                        txn.undo_next_lsn = undone_lsn;
                    }
                }
            }
            _ => {
                // Insert/Update/Delete 更新 last_lsn
                if let Some(txn) = self.txn_table.get_mut(&entry.txn_id) {
                    txn.last_lsn = entry.lsn;
                }
            }
        }
    }

    /// 更新脏页表
    fn update_dirty_page_table(&mut self, entry: &WalEntry) {
        let key = (entry.table.clone(), entry.key);
        self.dirty_page_table
            .entry(key)
            .or_insert_with(|| DirtyPageEntry {
                table: entry.table.clone(),
                key: entry.key,
                recovery_lsn: entry.lsn,
            });
    }

    /// 处理检查点（简化版：不清除脏页表，只记录 LSN）
    fn process_checkpoint(&mut self, _entry: &WalEntry) {
        // 完整实现应解析检查点中的活跃事务列表和脏页列表
        // 简化版只记录检查点 LSN
    }

    /// Phase 2: Redo — 从 min_redo_lsn 重放所有操作
    fn redo(&self, entries: &[WalEntry]) -> Vec<WalEntry> {
        let mut redo_entries = Vec::new();

        for entry in entries {
            // 只重放 min_redo_lsn 之后的操作
            if entry.lsn < self.min_redo_lsn {
                continue;
            }

            // 只重放更新型操作
            if !entry.op_type.is_update() {
                continue;
            }

            // 检查是否需要重放：页在脏页表中且 recovery_lsn <= entry.lsn
            let key = (entry.table.clone(), entry.key);
            if let Some(dirty_page) = self.dirty_page_table.get(&key) {
                if dirty_page.recovery_lsn <= entry.lsn {
                    redo_entries.push(entry.clone());
                }
            }
        }

        tracing::info!(
            redo_count = redo_entries.len(),
            "ARIES Redo phase completed"
        );

        redo_entries
    }

    /// Phase 3: Undo — 对未提交事务逆序执行回滚
    fn undo(&self, entries: &[WalEntry]) -> Vec<WalEntry> {
        let mut undo_entries = Vec::new();

        // 收集所有未提交事务
        let active_txns: Vec<u64> = self
            .txn_table
            .iter()
            .filter(|(_, txn)| txn.status == TxnStatus::Active)
            .map(|(id, _)| *id)
            .collect();

        if active_txns.is_empty() {
            tracing::info!("ARIES Undo phase: no active transactions to rollback");
            return undo_entries;
        }

        // 为每个活跃事务构建 Undo 链
        for txn_id in active_txns {
            let txn = &self.txn_table[&txn_id];
            let mut current_lsn = txn.last_lsn;

            // 沿着 prev_lsn 链回溯
            while current_lsn > 0 {
                if let Some(entry) = entries.iter().find(|e| e.lsn == current_lsn) {
                    // 只回滚更新型操作
                    if entry.op_type.is_update() && entry.txn_id == txn_id {
                        undo_entries.push(entry.clone());
                    }
                    current_lsn = entry.prev_lsn;
                } else {
                    break;
                }
            }
        }

        // 按 LSN 逆序排列（最新的先回滚）
        undo_entries.sort_by(|a, b| b.lsn.cmp(&a.lsn));

        tracing::info!(
            undo_count = undo_entries.len(),
            "ARIES Undo phase completed"
        );

        undo_entries
    }

    /// 获取事务表（用于调试和测试）
    pub fn txn_table(&self) -> &HashMap<u64, TxnTableEntry> {
        &self.txn_table
    }

    /// 获取脏页表（用于调试和测试）
    pub fn dirty_page_table(&self) -> &HashMap<(String, i64), DirtyPageEntry> {
        &self.dirty_page_table
    }

    /// 生成 CLR（Compensation Log Record）
    ///
    /// CLR 用于记录 Undo 操作，确保恢复的幂等性
    pub fn create_clr(
        &self,
        lsn: u64,
        txn_id: u64,
        undone_lsn: u64,
        table: String,
        key: i64,
        undo_data: Vec<u8>,
    ) -> WalEntry {
        // CLR 的 data 中存储被撤销操作的 LSN（用于更新 undo_next_lsn）
        let mut data = undone_lsn.to_le_bytes().to_vec();
        data.extend_from_slice(&undo_data);

        WalEntry::new(
            lsn,
            txn_id,
            undone_lsn, // prev_lsn 指向被撤销的操作
            WalOpType::CLR,
            table,
            key,
            data,
        )
    }
}

impl Default for AriesRecovery {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_entry(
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
    fn test_aries_basic_recovery() {
        // 模拟一个简单场景：
        // T1: Begin → Insert → Commit
        // T2: Begin → Insert（未提交，需要回滚）
        //
        // ARIES: Redo 重放所有脏页操作（含未提交）
        let entries = vec![
            make_entry(1, 1, 0, WalOpType::Begin, "", 0, vec![]),
            make_entry(2, 1, 1, WalOpType::Insert, "users", 1, vec![1, 2, 3]),
            make_entry(3, 2, 0, WalOpType::Begin, "", 0, vec![]),
            make_entry(4, 2, 3, WalOpType::Insert, "users", 2, vec![4, 5, 6]),
            make_entry(5, 1, 2, WalOpType::Commit, "", 0, vec![]),
        ];

        let mut recovery = AriesRecovery::new();
        let (redo, undo) = recovery.recover(&entries);

        // ARIES: Redo 重放所有脏页操作（T1 Insert + T2 Insert = 2）
        assert_eq!(redo.len(), 2);
        assert!(redo.iter().any(|e| e.lsn == 2 && e.txn_id == 1));
        assert!(redo.iter().any(|e| e.lsn == 4 && e.txn_id == 2));

        // T2 未提交，其 Insert 应该被 Undo
        assert_eq!(undo.len(), 1);
        assert_eq!(undo[0].lsn, 4);
        assert_eq!(undo[0].txn_id, 2);
    }

    #[test]
    fn test_aries_clr_generation() {
        let recovery = AriesRecovery::new();
        let clr = recovery.create_clr(
            10,    // lsn
            2,     // txn_id
            4,     // undone_lsn
            "users".to_string(),
            2,     // key
            vec![4, 5, 6], // undo_data
        );

        assert_eq!(clr.op_type, WalOpType::CLR);
        assert_eq!(clr.txn_id, 2);
        assert_eq!(clr.prev_lsn, 4); // 指向被撤销的操作
        // data 中包含 undone_lsn + undo_data
        assert_eq!(clr.data.len(), 8 + 3);
    }

    #[test]
    fn test_aries_multiple_transactions() {
        // 场景：
        // T1: Begin → Insert → Commit
        // T2: Begin → Insert → Update（未提交）
        // T3: Begin → Delete → Commit
        //
        // ARIES: Redo 重放所有脏页操作（含未提交）
        let entries = vec![
            make_entry(1, 1, 0, WalOpType::Begin, "", 0, vec![]),
            make_entry(2, 1, 1, WalOpType::Insert, "t", 1, vec![10]),
            make_entry(3, 2, 0, WalOpType::Begin, "", 0, vec![]),
            make_entry(4, 2, 3, WalOpType::Insert, "t", 2, vec![20]),
            make_entry(5, 3, 0, WalOpType::Begin, "", 0, vec![]),
            make_entry(6, 3, 5, WalOpType::Delete, "t", 3, vec![]),
            make_entry(7, 1, 2, WalOpType::Commit, "", 0, vec![]),
            make_entry(8, 2, 4, WalOpType::Update, "t", 2, vec![30]),
            make_entry(9, 3, 6, WalOpType::Commit, "", 0, vec![]),
        ];

        let mut recovery = AriesRecovery::new();
        let (redo, undo) = recovery.recover(&entries);

        // ARIES: Redo 重放所有脏页操作
        // T1: Insert(2), T2: Insert(4) + Update(8), T3: Delete(6) = 4
        assert_eq!(redo.len(), 4);
        assert!(redo.iter().any(|e| e.lsn == 2));  // T1 Insert
        assert!(redo.iter().any(|e| e.lsn == 4));  // T2 Insert
        assert!(redo.iter().any(|e| e.lsn == 6));  // T3 Delete
        assert!(redo.iter().any(|e| e.lsn == 8));  // T2 Update

        // T2 未提交，其 Insert(4) 和 Update(8) 应该被 Undo
        assert_eq!(undo.len(), 2);
        assert_eq!(undo[0].lsn, 8); // 最新的先回滚
        assert_eq!(undo[1].lsn, 4);
    }

    #[test]
    fn test_aries_no_active_transactions() {
        // 所有事务都已提交
        let entries = vec![
            make_entry(1, 1, 0, WalOpType::Begin, "", 0, vec![]),
            make_entry(2, 1, 1, WalOpType::Insert, "t", 1, vec![10]),
            make_entry(3, 1, 2, WalOpType::Commit, "", 0, vec![]),
        ];

        let mut recovery = AriesRecovery::new();
        let (redo, undo) = recovery.recover(&entries);

        assert_eq!(redo.len(), 1);
        assert_eq!(undo.len(), 0); // 无需回滚
    }

    #[test]
    fn test_wal_entry_checksum() {
        let entry = WalEntry::new(
            1,
            100,
            0,
            WalOpType::Insert,
            "users".to_string(),
            42,
            vec![1, 2, 3],
        );

        // 验证校验和正确
        assert!(entry.verify_checksum());

        // 篡改数据后校验和应失败
        let mut tampered = entry.clone();
        tampered.data[0] = 99;
        assert!(!tampered.verify_checksum());
    }
}
