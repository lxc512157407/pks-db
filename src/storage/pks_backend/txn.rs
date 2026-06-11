/// PKS-DB 事务操作模块
///
/// 事务管理实现：
/// - begin：开始事务
/// - commit：提交事务
/// - rollback：回滚事务
use crate::error::{PksError, PksResult};

use super::open::PksBackend;
use super::transaction::{Transaction, TransactionStatus};

impl PksBackend {
    pub fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        if txns.contains_key(txn_id) {
            return Err(PksError::TransactionError(format!(
                "事务 {} 已存在",
                txn_id
            )));
        }

        let txn = Transaction {
            txn_id: txn_id.to_string(),
            status: TransactionStatus::Active,
            snapshot: std::collections::HashMap::new(),
        };

        txns.insert(txn_id.to_string(), txn.clone());
        Ok(txn)
    }

    pub fn commit(&self, txn_id: &str) -> PksResult<()> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        let txn = txns
            .get_mut(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("事务 {} 不存在", txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "事务 {} 状态无效",
                txn_id
            )));
        }

        self.db()?.flush()?;
        txn.status = TransactionStatus::Committed;
        Ok(())
    }

    pub fn rollback(&self, txn_id: &str) -> PksResult<()> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        let txn = txns
            .get_mut(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("事务 {} 不存在", txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "事务 {} 状态无效",
                txn_id
            )));
        }

        // 恢复快照数据
        for (key, bytes) in &txn.snapshot {
            let (table, key_val) = super::utils::parse_snapshot_key(key);
            let ns = self.ns(table)?;
            ns.insert(key_val.to_le_bytes(), bytes.clone())?;
        }

        txn.status = TransactionStatus::RolledBack;
        Ok(())
    }
}
