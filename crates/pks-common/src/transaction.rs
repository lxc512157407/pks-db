//! 事务上下文类型（Plan34 S3-b：自 src/storage/pks_backend/transaction.rs 下沉）
//!
//! 纯数据契约；原位 re-export 保持
//! `crate::storage::pks_backend::{Transaction, TransactionStatus}` 零改动
//! （StorageBackend trait 签名 begin() 消费它）。

use std::collections::HashMap;

/// 事务状态
#[derive(Debug, Clone, PartialEq)]
pub enum TransactionStatus {
    Active,
    Committed,
    RolledBack,
}

/// 隔离级别（plan61 P1.1，2026-10-08）：SQL 标准三级 + PG 语义对齐。
///
/// **引擎现实映射（诚实口径，非虚标）**：
/// - `ReadCommitted`：语句级快照。提交时**跳** OCC 行级校验（RC 不防丢失更新）。
/// - `RepeatableRead`：事务级快照 + first-committer-wins 行级校验
///   （`validate_occ_read_set` 已实现，防丢失更新；等效 PG RR 的部分面）。
/// - `Serializable`：RR 全部 + **注记非 SSI**——只做强化的读写冲突检测，
///   不做 predicate lock / SSI 验证图（plan61 §五 明确不做 SSI）。
/// 解析入口：[`IsolationLevel::from_sql_keyword`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsolationLevel {
    ReadCommitted,
    RepeatableRead,
    Serializable,
}

impl Default for IsolationLevel {
    /// 默认 REPEATABLE READ：与引擎现状对齐（first-committer-wins 行级
    /// 校验默认生效——validate_occ_read_set 无条件调用）。若默认 RC 会让
    /// 既有防丢失更新语义静默降级，属行为倒退。
    fn default() -> Self {
        IsolationLevel::RepeatableRead
    }
}

impl IsolationLevel {
    /// SQL 关键字解析（大小写不敏感）。接受 SQL 标准 + MySQL/PG 惯用形态。
    /// `Uncommitted`（脏读）**拒绝**——引擎无脏读实现，虚接即撒谎（PG 亦然
    /// 把它当 RC 处理，本处直接拒绝更诚实）。
    pub fn from_sql_keyword(kw: &str) -> Option<Self> {
        match kw.trim().to_ascii_lowercase().as_str() {
            "read committed" | "read committed isolation" | "rc" => {
                Some(IsolationLevel::ReadCommitted)
            }
            "repeatable read" | "rr" | "snapshot" => Some(IsolationLevel::RepeatableRead),
            "serializable" | "sr" => Some(IsolationLevel::Serializable),
            _ => None,
        }
    }

    /// 提交时是否执行 OCC 行级 first-committer-wins 校验。
    pub fn commits_with_occ_check(self) -> bool {
        !matches!(self, IsolationLevel::ReadCommitted)
    }

    /// 规范名（错误消息 / SHOW 面）。
    pub fn as_sql_keyword(self) -> &'static str {
        match self {
            IsolationLevel::ReadCommitted => "read committed",
            IsolationLevel::RepeatableRead => "repeatable read",
            IsolationLevel::Serializable => "serializable",
        }
    }
}

/// 事务上下文
///
/// W7（方案 C 简化 MVCC）：增加 begin_ts / commit_ts 时间戳，
/// 不做版本链，仅做提交时序判断，支撑 Snapshot Isolation 语义。
#[derive(Debug, Clone)]
pub struct Transaction {
    pub txn_id: String,
    pub status: TransactionStatus,
    pub snapshot: HashMap<String, Vec<u8>>,
    /// 事务开始时间戳（begin 时分配）
    pub begin_ts: u64,
    /// 事务提交时间戳（commit 时分配），None 表示未提交
    pub commit_ts: Option<u64>,
    /// plan61 P1.1：本事务的隔离级别（begin 时继承 executor 会话默认态，
    /// 可经事务内 SET TRANSACTION 覆写）。提交校验强度据此分级。
    pub isolation_level: IsolationLevel,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_txn() -> Transaction {
        Transaction {
            txn_id: "txn-1".into(),
            status: TransactionStatus::Active,
            snapshot: HashMap::from([("k".to_string(), vec![1u8, 2, 3])]),
            begin_ts: 100,
            commit_ts: None,
            isolation_level: IsolationLevel::default(),
        }
    }

    #[test]
    fn transaction_status_equality_semantics() {
        assert_eq!(TransactionStatus::Active, TransactionStatus::Active);
        assert_ne!(TransactionStatus::Active, TransactionStatus::Committed);
        assert_ne!(TransactionStatus::Committed, TransactionStatus::RolledBack);
        assert_ne!(TransactionStatus::RolledBack, TransactionStatus::Active);
    }

    #[test]
    fn transaction_status_is_cloneable() {
        let s = TransactionStatus::Committed;
        let c = s.clone();
        assert_eq!(s, c);
    }

    #[test]
    fn transaction_construction_defaults() {
        let txn = sample_txn();
        assert_eq!(txn.txn_id, "txn-1");
        assert_eq!(txn.status, TransactionStatus::Active);
        assert_eq!(txn.begin_ts, 100);
        assert!(txn.commit_ts.is_none(), "未提交事务 commit_ts 必须为 None");
        assert_eq!(txn.snapshot.get("k").map(|v| v.as_slice()), Some(&[1u8, 2, 3][..]));
    }

    #[test]
    fn transaction_commit_ts_transition() {
        // Snapshot Isolation 契约：commit 时分配 commit_ts
        let mut txn = sample_txn();
        txn.status = TransactionStatus::Committed;
        txn.commit_ts = Some(200);
        assert!(txn.commit_ts.unwrap() > txn.begin_ts, "提交时间戳必须晚于开始时间戳");
    }

    #[test]
    fn transaction_clone_is_deep_on_snapshot() {
        let txn = sample_txn();
        let mut clone = txn.clone();
        clone.snapshot.insert("k2".into(), vec![9]);
        assert!(
            !txn.snapshot.contains_key("k2"),
            "clone 后修改副本 snapshot 不得影响原事务"
        );
    }

    // ── plan61 P1.1：隔离级解析与分级语义 ──────────────────────────────

    #[test]
    fn isolation_level_parses_sql_keywords() {
        use super::IsolationLevel;
        assert_eq!(
            IsolationLevel::from_sql_keyword("read committed"),
            Some(IsolationLevel::ReadCommitted)
        );
        assert_eq!(
            IsolationLevel::from_sql_keyword("REPEATABLE READ"),
            Some(IsolationLevel::RepeatableRead)
        );
        assert_eq!(
            IsolationLevel::from_sql_keyword("serializable"),
            Some(IsolationLevel::Serializable)
        );
        // 脏读拒绝（引擎无实现，虚接即撒谎）
        assert_eq!(IsolationLevel::from_sql_keyword("read uncommitted"), None);
        assert_eq!(IsolationLevel::from_sql_keyword("garbage"), None);
    }

    #[test]
    fn isolation_level_default_is_rr() {
        use super::IsolationLevel;
        assert_eq!(
            IsolationLevel::default(),
            IsolationLevel::RepeatableRead,
            "默认 RR = 与 OCC first-committer-wins 无条件校验的历史语义对齐"
        );
    }

    #[test]
    fn isolation_level_gates_occ_check() {
        use super::IsolationLevel;
        // RC 语句级快照不防丢失更新 ⇒ 跳校验
        assert!(!IsolationLevel::ReadCommitted.commits_with_occ_check());
        // RR/SR 执行 first-committer-wins 行级校验
        assert!(IsolationLevel::RepeatableRead.commits_with_occ_check());
        assert!(IsolationLevel::Serializable.commits_with_occ_check());
    }
}
