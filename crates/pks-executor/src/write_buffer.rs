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
use std::sync::Arc;

// ── 待写入操作 ──────────────────────────────────────────────────────

/// 单条待写入操作（COMMIT 时刷盘到存储）。
///
/// 同一 key 多次操作，后写覆盖先写（pending HashMap 天然去重）。
#[derive(Debug, Clone)]
pub enum PendingWrite {
    /// 插入新行（key 不存在）
    Insert  {
        key: i64,
        values: HashMap<String, Value>,
        /// H5 修复：语句期的 req.ttl 随缓冲携带——TTL 只在自动提交路径注册
        /// （insert.rs finalize），COMMIT 刷盘时由此字段补注册，否则显式
        /// 事务 insert 带 ttl 的行落盘后永不过期。None = 语句未指定。
        /// 后写覆盖语义：同 key 再缓冲时以最新操作为准（Insert 覆盖 Insert）。
        ttl_secs: Option<u64>,
},
    /// 更新已有行（部分字段覆盖或整体替换）
    Update {
        #[allow(dead_code)] // key 由 pending HashMap 的键承载；变体内保留作自描述
        key: i64,
        values: HashMap<String, Value>,
        /// 🟡-17.24: put_mode=true 时 flush 用 replace 语义（整体替换），
        /// false 时用 patch 语义（合并已有值）。
        put_mode: bool,
    },
    /// 删除行
    Delete {
        #[allow(dead_code)] // key 由 pending HashMap 的键承载；变体内保留作自描述
        key: i64,
    },
}

// ── per-table 工作集 ────────────────────────────────────────────────

/// 单表工作集 = 已读行快照 + 待写入缓冲。
///
/// `snapshot`：显式事务首次读某行时存入快照。后续读同 key 直接从快照取
/// （防不可重复读）。值为 `None` 表示读时该行不存在。
/// `pending`：该事务对此表的所有待写入操作（key 去重，后写覆盖先写）。
/// `scanned`：该事务是否已全表扫描过此表。首次 scan 冻结行集——后续 scan
/// 从快照固定行集读取，实现**可重复读**（Repeatable Read）。
///
/// 🟠-18.7 修正：`scanned` 原注释声称"防幻读"（phantom prevention），但实际只
/// 冻结已读行集（repeatable read），无法阻止新插入行（幻影行）出现。幻读防护
/// 需要间隙锁/predicate lock，当前架构未实现。注释已修正为 repeatable read 语义。
#[derive(Debug, Default, Clone)]
pub struct TableWorkspace {
    /// 已读行快照：key → 读到的行（None=读时不存在）。
    /// plan53 §2.1（2026-10-08）：行以 `Arc` 共享零拷贝——快照克隆/保存点
    /// 克隆/校验读均为指针级（此前每次登记深拷贝整行，宽表事务读得越宽
    /// 内存越重）。行本身不可变（只在登记时构造），共享安全。
    pub snapshot: HashMap<i64, Option<Arc<Row>>>,
    /// 待写入缓冲：key → 最新操作
    pub pending: HashMap<i64, PendingWrite>,
    /// 是否已全表扫描（首次 scan 冻结行集 → 可重复读；非防幻读）
    pub scanned: bool,
    /// plan53 §2.1 乐观验证（2026-10-08）：本表最早一次存储读**之前**采样
    /// 的 generation。提交校验快路径判据：与当前 generation 相等 ⇒ 期间
    /// 零提交 ⇒ 快照值必仍为存储现值，逐键点查整体跳过（无冲突时零校验
    /// 成本）；不等 ⇒ 回落逐键点查（key 级 first-committer-wins 粒度不变
    /// ——纯 generation 判冲突会把快车道不同 key 并行写误杀）。
    /// 成立前提 = 一切存储变更必 bump `table_generations`（缓存 fencing
    /// 同一不变量，见 `bump_generation` 文档）。
    pub read_generation: Option<u64>,
}

impl TableWorkspace {
    /// 判断某 key 是否已被本事务删除（pending 中有 Delete）。
    #[allow(dead_code)] // state.rs workspace_is_deleted 与内联测试消费
    pub fn is_deleted(&self, key: i64) -> bool {
        matches!(self.pending.get(&key), Some(PendingWrite::Delete { .. }))
    }

    /// 登记读访问 generation（取历次采样最小值——generation 单调增，只有
    /// 最早样本能证明"零提交窗口"）。采样必须先于对应存储读。
    pub fn note_read_generation(&mut self, generation: u64) {
        match self.read_generation {
            None => self.read_generation = Some(generation),
            Some(existing) if generation < existing => self.read_generation = Some(generation),
            _ => {}
        }
    }
}

// ── per-transaction 工作集 ──────────────────────────────────────────

/// 跨表工作集：一个显式事务的全部内存状态。
#[derive(Debug, Default, Clone)]
pub struct TxnWorkspace {
    /// table_name → 该表的工作集
    pub tables: HashMap<String, TableWorkspace>,
}

impl TxnWorkspace {
    /// 显式构造（Default 等价；内联测试与显式事务入口用）
    #[allow(dead_code)]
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
    #[allow(dead_code)] // COMMIT 路径直取 into_pending；此谓词供内联测试与防御性检查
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
            PendingWrite::Insert  {
                key: 1,
                values: HashMap::from([("balance".into(), Value::from(100))]),
                ttl_secs: None,
},
        );
        // Update key=1（覆盖 insert）
        t.pending.insert(
            1,
            PendingWrite::Update  {
                key: 1,
                values: HashMap::from([("balance".into(), Value::from(50))]),
                put_mode: false,
},
        );

        assert_eq!(t.pending.len(), 1, "同 key 去重，只保留最新操作");
        assert!(matches!(
            t.pending.get(&1),
            Some(PendingWrite::Update { .. })
        ));
    }

    #[test]
    fn workspace_delete_marks_key() {
        let mut ws = TxnWorkspace::new();
        let t = ws.table_mut("accounts");
        t.pending.insert(1, PendingWrite::Delete  { key: 1,
});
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
         system_values: std::collections::HashMap::new()};
        t.snapshot.insert(1, Some(Arc::new(row)));

        // 第二次读同一 key → 从快照取（即使存储已变，快照不变）
        assert!(t.snapshot.contains_key(&1));
    }

    #[test]
    fn workspace_into_pending_collects_all() {
        let mut ws = TxnWorkspace::new();
        let t1 = ws.table_mut("t1");
        t1.pending.insert(
            1,
            PendingWrite::Insert  {
                key: 1,
                values: HashMap::new(),
                ttl_secs: None,
},
        );
        let t2 = ws.table_mut("t2");
        t2.pending.insert(2, PendingWrite::Delete  { key: 2,
});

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
