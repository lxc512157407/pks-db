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

use super::checkpoint::decode_checkpoint;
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
    ///
    /// ARIES 语义：Analysis 从**最后一个检查点**开始。检查点内嵌的事务表/脏页表
    /// 快照作为初始状态，随后前向扫描其后日志做增量更新。检查点之前的 Begin/Commit
    /// 等记录不再重放（其效果已体现在快照中）。
    fn analysis(&mut self, entries: &[WalEntry]) {
        // 定位最后一个检查点并种子化初始状态
        let start_idx = match entries
            .iter()
            .rposition(|e| e.op_type == WalOpType::Checkpoint)
        {
            Some(i) => {
                self.process_checkpoint(&entries[i]);
                i + 1
            }
            None => 0,
        };

        for entry in &entries[start_idx..] {
            // 更新事务表（Begin/Insert/Update/Delete/CLR/Abort/Commit）
            if entry.op_type.is_transactional() || entry.op_type == WalOpType::Commit {
                self.update_txn_table(entry);
            }

            // 更新脏页表
            if entry.op_type.is_update() {
                self.update_dirty_page_table(entry);
            }
        }

        // 计算最小 Redo LSN = 最早未刷盘脏页的 recovery_lsn
        // （含检查点内嵌脏页，其 recovery_lsn 可能 < 检查点 LSN，故 Redo 仍需回扫
        //   检查点之前的日志条目——这正是 Fuzzy Checkpoint 不暂停写入的代价）
        self.min_redo_lsn = self
            .dirty_page_table
            .values()
            .map(|p| p.recovery_lsn)
            .min()
            .unwrap_or(u64::MAX);

        // 无脏页时从最后一个检查点开始 Redo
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

    /// 处理 Fuzzy Checkpoint：解析内嵌事务表/脏页表快照，种子化 Analysis 初始状态
    ///
    /// 载荷损坏（旧式空检查点或截断）时回退为仅记录 LSN，不影响后续前向扫描。
    fn process_checkpoint(&mut self, entry: &WalEntry) {
        self.last_checkpoint_lsn = entry.lsn;
        let Some((active_txns, dirty_pages)) = decode_checkpoint(&entry.data) else {
            tracing::warn!(
                lsn = entry.lsn,
                "checkpoint payload unreadable; ignoring embedded tables"
            );
            return;
        };
        // 种子化事务表（检查点时刻仍活跃的事务）
        for t in active_txns {
            self.txn_table.insert(
                t.txn_id,
                TxnTableEntry {
                    txn_id: t.txn_id,
                    status: TxnStatus::Active,
                    last_lsn: t.last_lsn,
                    undo_next_lsn: t.last_lsn,
                },
            );
        }
        // 种子化脏页表（检查点时刻未刷盘的脏页）
        for p in dirty_pages {
            self.dirty_page_table.insert(
                (p.table.clone(), p.key),
                DirtyPageEntry {
                    table: p.table.clone(),
                    key: p.key,
                    recovery_lsn: p.recovery_lsn,
                },
            );
        }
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
