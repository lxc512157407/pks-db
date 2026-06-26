/// PKS-DB 浜嬪姟鎿嶄綔妯″潡
///
/// 浜嬪姟绠＄悊瀹炵幇锛?/// - begin锛氬紑濮嬩簨鍔?/// - commit锛氭彁浜や簨鍔?/// - rollback锛氬洖婊氫簨鍔?use crate::error::{PksError, PksResult};

use super::open::PksBackend;
use super::transaction::{Transaction, TransactionStatus};

impl PksBackend {
    pub fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;

        if txns.contains_key(txn_id) {
            return Err(PksError::TransactionError(format!(
                "浜嬪姟 {} 宸插瓨鍦?,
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
            .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;

        let txn = txns
            .get_mut(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("浜嬪姟 {} 涓嶅瓨鍦?, txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "浜嬪姟 {} 鐘舵€佹棤鏁?,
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
            .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;

        let txn = txns
            .get_mut(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("浜嬪姟 {} 涓嶅瓨鍦?, txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "浜嬪姟 {} 鐘舵€佹棤鏁?,
                txn_id
            )));
        }

        // 鎭㈠蹇収鏁版嵁
        for (key, bytes) in &txn.snapshot {
            let (table, key_val) = super::utils::parse_snapshot_key(key);
            let ns = self.ns(table)?;
            ns.insert(key_val.to_le_bytes(), bytes.clone())?;
        }

        txn.status = TransactionStatus::RolledBack;
        Ok(())
    }
}
