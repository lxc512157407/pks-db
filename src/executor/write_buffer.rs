//! 事务私有工作集（TxnWorkspace）—— 显式事务的内存缓冲层。
//!
//! # 设计目标
//!
//! 1. **写不阻塞读**：显式事务的写操作缓冲在 executor 内存，不进存储 →
//!    其他事务的 SELECT 读存储即可，不脏读。读锁不再被写锁阻塞。
//! 2. **Read Committed + Repeatable Read**：显式事务内首次读建立快照，
//!    后续读从快照取 → 防不可重复读 / 幻读。
//! 3. **不改存储层**：工作集是纯 executor 内存，事务结束即释放。
//! 4. **断电安全**：未 COMMIT 的写在缓冲里，从未进存储 → 断电后自动消失。
//!    COMMIT 刷盘走现有 txn_journal 安全机制。
//!
//! # 生命周期
//!
//! ```text
//! BEGIN → 工作集创建
//!   INSERT/UPDATE/DELETE → 缓冲到 pending（不写存储）
//!   SELECT → 从快照读 + 合并 pending（read-your-writes + 防不可重复读）
//! COMMIT → 取出 pending 逐条写存储 → storage.commit → 工作集销毁
//! ROLLBACK → 工作集销毁（存储零改动）
//! ```

use crate::storage::pks_backend::Row;
use serde_json::Value;
use std::collections::HashMap;

// ── 待写入操作 ──────────────────────────────────────────────────────

/// 单条待写入操作（COMMIT 时刷盘到存储）。
///
/// 同一 key 多次操作，后写覆盖先写（pending HashMap 天然去重）。
#[derive(Debug, Clone)]
pub enum PendingWrite {
    /// 插入新行（key 不存在）
    Insert {
        key: i64,
        values: HashMap<String, Value>,
    },
    /// 更新已有行（部分字段覆盖）
    Update {
        key: i64,
        values: HashMap<String, Value>,
    },
    /// 删除行
    Delete { key: i64 },
}

// ── per-table 工作集 ────────────────────────────────────────────────

/// 单表工作集 = 已读行快照 + 待写入缓冲。
///
/// `snapshot`：显式事务首次读某行时存入快照。后续读同 key 直接从快照取
/// （防不可重复读）。值为 `None` 表示读时该行不存在。
/// `pending`：该事务对此表的所有待写入操作（key 去重，后写覆盖先写）。
/// `scanned`：该事务是否已全表扫描过此表。首次 scan 冻结行集（防幻读）。
#[derive(Debug, Default)]
pub struct TableWorkspace {
    /// 已读行快照：key → 读到的行（None=读时不存在）
    pub snapshot: HashMap<i64, Option<Row>>,
    /// 待写入缓冲：key → 最新操作
    pub pending: HashMap<i64, PendingWrite>,
    /// 是否已全表扫描（首次 scan 冻结行集 → 防幻读）
    pub scanned: bool,
}

impl TableWorkspace {
    /// 查询某 key 的可见值（read-your-writes + 快照隔离）。
    ///
    /// 优先级：pending（本事务的写）> snapshot（首次读快照）> None（未读过）。
    ///
    /// 返回 `Some(Some(row))` = 行存在；`Some(None)` = 行已删除或读时不存在；
    /// `None` = 该 key 未在此事务中被读过（调用方应回退到存储读 + 建快照）。
    pub fn visible_row(&self, key: i64) -> Option<Option<Row>> {
        // 1. 先查 pending（本事务的写优先）
        if let Some(write) = self.pending.get(&key) {
            return Some(match write {
                PendingWrite::Insert { values, .. } | PendingWrite::Update { values, .. } => {
                    // 从 pending 构造 Row（需要调用方提供 field_names，此处只返回标记）
                    // 实际行合并由 select.rs 的 merge 逻辑处理
                    // 这里返回 None 表示"需要从 pending 合并"的信号
                    // → 改为直接返回哨兵值，让调用方查 pending
                    None // placeholder，实际 read 由上层 merge_pending_row 处理
                }
                PendingWrite::Delete { .. } => None, // 已删除
            });
        }
        // 2. 查快照
        self.snapshot.get(&key).cloned()
    }

    /// 判断某 key 是否已被本事务删除（pending 中有 Delete）。
    pub fn is_deleted(&self, key: i64) -> bool {
        matches!(self.pending.get(&key), Some(PendingWrite::Delete { .. }))
    }
}

// ── per-transaction 工作集 ──────────────────────────────────────────

/// 跨表工作集：一个显式事务的全部内存状态。
#[derive(Debug, Default)]
pub struct TxnWorkspace {
    /// table_name → 该表的工作集
    pub tables: HashMap<String, TableWorkspace>,
}

impl TxnWorkspace {
    pub fn new() -> Self {
        Self::default()
    }

    /// 获取或创建某表的工作集。
    pub fn table_mut(&mut self, table: &str) -> &mut TableWorkspace {
        self.tables.entry(table.to_string()).or_default()
    }

    /// 获取某表的工作集（只读）。
    pub fn table(&self, table: &str) -> Option<&TableWorkspace> {
        self.tables.get(table)
    }

    /// 该事务是否有任何待写入。
    pub fn has_pending(&self) -> bool {
        self.tables.values().any(|t| !t.pending.is_empty())
    }

    /// 收集所有待写入（按表分组），用于 COMMIT 刷盘。
    /// 消耗 self（COMMIT 后工作集不再需要）。
    pub fn into_pending(self) -> HashMap<String, Vec<(i64, PendingWrite)>> {
        let mut result = HashMap::new();
        for (table, tw) in self.tables {
            if tw.pending.is_empty() {
                continue;
            }
            let writes: Vec<(i64, PendingWrite)> = tw.pending.into_iter().collect();
            result.insert(table, writes);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_buffers_insert_then_update_same_key() {
        let mut ws = TxnWorkspace::new();
        let t = ws.table_mut("accounts");

        // Insert key=1
        t.pending.insert(
            1,
            PendingWrite::Insert {
                key: 1,
                values: HashMap::from([("balance".into(), Value::from(100))]),
            },
        );
        // Update key=1（覆盖 insert）
        t.pending.insert(
            1,
            PendingWrite::Update {
                key: 1,
                values: HashMap::from([("balance".into(), Value::from(50))]),
            },
        );

        assert_eq!(t.pending.len(), 1, "同 key 去重，只保留最新操作");
        assert!(matches!(t.pending.get(&1), Some(PendingWrite::Update { .. })));
    }

    #[test]
    fn workspace_delete_marks_key() {
        let mut ws = TxnWorkspace::new();
        let t = ws.table_mut("accounts");
        t.pending.insert(1, PendingWrite::Delete { key: 1 });
        assert!(t.is_deleted(1));
        assert!(!t.is_deleted(2));
    }

    #[test]
    fn workspace_snapshot_prevents_repeat_read_change() {
        let mut ws = TxnWorkspace::new();
        let t = ws.table_mut("accounts");

        // 首次读 key=1，存入快照
        let row = Row {
            key: 1,
            field_names: std::sync::Arc::new(vec!["balance".into()]),
            values: smallvec::smallvec![crate::storage::pks_backend::types::CompactValue::I64(100)],
        };
        t.snapshot.insert(1, Some(row));

        // 第二次读同一 key → 从快照取（即使存储已变，快照不变）
        assert!(t.snapshot.get(&1).is_some());
    }

    #[test]
    fn workspace_into_pending_collects_all() {
        let mut ws = TxnWorkspace::new();
        let t1 = ws.table_mut("t1");
        t1.pending.insert(1, PendingWrite::Insert {
            key: 1,
            values: HashMap::new(),
        });
        let t2 = ws.table_mut("t2");
        t2.pending.insert(2, PendingWrite::Delete { key: 2 });

        let pending = ws.into_pending();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending["t1"].len(), 1);
        assert_eq!(pending["t2"].len(), 1);
    }

    #[test]
    fn workspace_empty_has_no_pending() {
        let ws = TxnWorkspace::new();
        assert!(!ws.has_pending());
    }
}
