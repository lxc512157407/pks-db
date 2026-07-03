//! WAL 事务管理器（W13 ARIES 集成）
//!
//! 实现成熟度: [Full]
//!
//! 提供事务级 WAL 写入，支持：
//! - Begin/Commit/Abort 事务生命周期
//! - 自动维护 prev_lsn 链
//! - 与 AriesRecovery 配合实现崩溃恢复

use super::types::{WalEntry, WalOpType};
use super::group_commit::GroupCommitWal;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};

/// 事务上下文
pub struct TransactionContext {
    /// 事务 ID
    pub txn_id: u64,
    /// 该事务最后一条日志的 LSN（用于 prev_lsn 链）
    pub last_lsn: u64,
    /// 事务是否活跃
    pub active: bool,
}

/// WAL 事务管理器
pub struct WalTxnManager {
    /// Group Commit WAL
    wal: GroupCommitWal,
    /// 全局事务 ID 分配器
    next_txn_id: AtomicU64,
}

impl WalTxnManager {
    /// 创建新的事务管理器
    pub fn new(wal: GroupCommitWal) -> Self {
        Self {
            wal,
            next_txn_id: AtomicU64::new(1),
        }
    }

    /// 分配新的事务 ID
    pub fn begin_transaction(&self) -> io::Result<TransactionContext> {
        let txn_id = self.next_txn_id.fetch_add(1, Ordering::SeqCst);

        // 写入 Begin 记录
        let entry = WalEntry::new(
            0,           // lsn: 由 WAL 分配
            txn_id,      // txn_id
            0,           // prev_lsn: 事务开始，无前驱
            WalOpType::Begin,
            String::new(),
            0,
            Vec::new(),
        );

        let lsn = self.wal.write(entry)?;

        Ok(TransactionContext {
            txn_id,
            last_lsn: lsn,
            active: true,
        })
    }

    /// 写入事务型操作日志
    pub fn write_operation(
        &self,
        ctx: &mut TransactionContext,
        op_type: WalOpType,
        table: String,
        key: i64,
        data: Vec<u8>,
    ) -> io::Result<u64> {
        if !ctx.active {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Transaction already committed or aborted",
            ));
        }

        let entry = WalEntry::new(
            0,              // lsn: 由 WAL 分配
            ctx.txn_id,     // txn_id
            ctx.last_lsn,   // prev_lsn: 指向上一条日志
            op_type,
            table,
            key,
            data,
        );

        let lsn = self.wal.write(entry)?;
        ctx.last_lsn = lsn;

        Ok(lsn)
    }

    /// 提交事务
    pub fn commit_transaction(&self, ctx: &mut TransactionContext) -> io::Result<u64> {
        if !ctx.active {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Transaction already committed or aborted",
            ));
        }

        let entry = WalEntry::new(
            0,
            ctx.txn_id,
            ctx.last_lsn,
            WalOpType::Commit,
            String::new(),
            0,
            Vec::new(),
        );

        let lsn = self.wal.write(entry)?;
        ctx.last_lsn = lsn;
        ctx.active = false;

        Ok(lsn)
    }

    /// 中止事务（写入 Abort 记录）
    pub fn abort_transaction(&self, ctx: &mut TransactionContext) -> io::Result<u64> {
        if !ctx.active {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Transaction already committed or aborted",
            ));
        }

        let entry = WalEntry::new(
            0,
            ctx.txn_id,
            ctx.last_lsn,
            WalOpType::Abort,
            String::new(),
            0,
            Vec::new(),
        );

        let lsn = self.wal.write(entry)?;
        ctx.last_lsn = lsn;
        ctx.active = false;

        Ok(lsn)
    }

    /// 写入 CLR（补偿日志记录）
    ///
    /// 用于部分回滚时记录撤销操作
    pub fn write_clr(
        &self,
        ctx: &mut TransactionContext,
        undone_lsn: u64,
        table: String,
        key: i64,
        undo_data: Vec<u8>,
    ) -> io::Result<u64> {
        // CLR 的 data 格式：[undone_lsn:8][undo_data...]
        let mut data = undone_lsn.to_le_bytes().to_vec();
        data.extend_from_slice(&undo_data);

        let entry = WalEntry::new(
            0,
            ctx.txn_id,
            undone_lsn, // prev_lsn 指向被撤销的操作
            WalOpType::CLR,
            table,
            key,
            data,
        );

        let lsn = self.wal.write(entry)?;
        ctx.last_lsn = lsn;

        Ok(lsn)
    }

    /// 写入检查点
    pub fn checkpoint(&self) -> io::Result<u64> {
        let entry = WalEntry::new(
            0, 0, 0,
            WalOpType::Checkpoint,
            String::new(),
            0,
            Vec::new(),
        );
        self.wal.write(entry)
    }

    /// 获取当前 LSN
    pub fn current_lsn(&self) -> u64 {
        self.wal.current_lsn()
    }

    /// 获取底层 WAL 引用
    pub fn wal(&self) -> &GroupCommitWal {
        &self.wal
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_transaction_lifecycle() {
        let dir = TempDir::new().unwrap();
        let config = super::super::types::WalConfig::new(dir.path().join("txn_test.wal"));
        let wal = GroupCommitWal::new(config).unwrap();
        let manager = WalTxnManager::new(wal);

        // 开始事务
        let mut ctx = manager.begin_transaction().unwrap();
        assert!(ctx.active);
        assert!(ctx.txn_id > 0);

        // 写入操作
        manager
            .write_operation(
                &mut ctx,
                WalOpType::Insert,
                "users".to_string(),
                1,
                vec![1, 2, 3],
            )
            .unwrap();

        // 提交
        manager.commit_transaction(&mut ctx).unwrap();
        assert!(!ctx.active);
    }

    #[test]
    fn test_transaction_abort() {
        let dir = TempDir::new().unwrap();
        let config = super::super::types::WalConfig::new(dir.path().join("abort_test.wal"));
        let wal = GroupCommitWal::new(config).unwrap();
        let manager = WalTxnManager::new(wal);

        let mut ctx = manager.begin_transaction().unwrap();
        manager
            .write_operation(
                &mut ctx,
                WalOpType::Insert,
                "users".to_string(),
                1,
                vec![4, 5, 6],
            )
            .unwrap();

        // 中止
        manager.abort_transaction(&mut ctx).unwrap();
        assert!(!ctx.active);
    }

    #[test]
    fn test_prev_lsn_chain() {
        let dir = TempDir::new().unwrap();
        let config = super::super::types::WalConfig::new(dir.path().join("chain_test.wal"));
        let wal = GroupCommitWal::new(config).unwrap();
        let manager = WalTxnManager::new(wal);

        let mut ctx = manager.begin_transaction().unwrap();
        let begin_lsn = ctx.last_lsn;

        // 写入多个操作，验证 prev_lsn 链
        let lsn1 = manager
            .write_operation(
                &mut ctx,
                WalOpType::Insert,
                "t".to_string(),
                1,
                vec![1],
            )
            .unwrap();
        assert_eq!(ctx.last_lsn, lsn1);

        let lsn2 = manager
            .write_operation(
                &mut ctx,
                WalOpType::Update,
                "t".to_string(),
                1,
                vec![2],
            )
            .unwrap();
        assert_eq!(ctx.last_lsn, lsn2);
        assert!(lsn2 > lsn1);
        assert!(lsn1 > begin_lsn);
    }
}
