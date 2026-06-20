/// Bitcask 后端更新操作的辅助方法
///
/// 从 update.rs 提取的事务快照保存、二进制行组装等内部辅助方法，
/// 控制文件长度（铁律 2）。
use crate::error::{PksError, PksResult};
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::{deserialize_row, serialize_row};
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::pks_backend::{CompactValue, Row};
use smallvec::SmallVec;

impl BitcaskBackend {
    /// 保存到事务快照
    ///
    /// A75: 只在 `txn_id` 为 `Some(id)` 时保存到指定事务；
    /// `None` 时跳过（非事务操作不需要快照）。
    pub(crate) fn save_to_snapshot(
        &self,
        table: &str,
        key: i64,
        old_bytes: &[u8],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        // A75: 非事务操作（txn_id=None）不保存快照
        let id = match txn_id {
            Some(id) => id,
            None => return Ok(()),
        };

        let snapshot_key = format!("{}\x00{}", table, key);
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
        if let Some(txn) = txns.get_mut(id) {
            if txn.status == crate::storage::pks_backend::TransactionStatus::Active
                && !txn.snapshot.contains_key(&snapshot_key)
            {
                txn.snapshot.insert(snapshot_key, old_bytes.to_vec());
            }
        }
        Ok(())
    }

    /// A76: 为事务保存插入记录快照（rollback 时删除该行）
    ///
    /// snapshot_key 格式 `insert:{table}\x00{key}`，old_bytes 为空。
    /// A75: 只在 `txn_id` 为 `Some(id)` 时保存；`None` 时跳过。
    pub(crate) fn save_insert_to_snapshot(
        &self,
        table: &str,
        key: i64,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        // A75: 非事务操作不保存快照
        let id = match txn_id {
            Some(id) => id,
            None => return Ok(()),
        };

        let snapshot_key = format!("insert:{}\x00{}", table, key);
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;
        if let Some(txn) = txns.get_mut(id) {
            if txn.status == crate::storage::pks_backend::TransactionStatus::Active
                && !txn.snapshot.contains_key(&snapshot_key)
            {
                txn.snapshot.insert(snapshot_key, Vec::new());
            }
        }
        Ok(())
    }

    /// 组装二进制更新后的 Row 并序列化为可比较的密封字节
    ///
    /// 从 old_bytes 反序列化（或建空 Row），按字段顺序应用 updates，
    /// 返回 (row, sealed_bytes)。sealed_bytes 用于与新值做相等比较。
    pub(crate) fn assemble_binary_row(
        &self,
        table: &str,
        key: i64,
        updates: &[CompactValue],
        old_bytes: &Option<Vec<u8>>,
    ) -> PksResult<(Row, Vec<u8>)> {
        let field_names = get_field_names(table);
        let mut row = if let Some(ref bytes) = old_bytes {
            deserialize_row(bytes, table).unwrap_or_else(|| Row {
                key,
                field_names: field_names.clone(),
                values: SmallVec::new(),
            })
        } else {
            Row {
                key,
                field_names: field_names.clone(),
                values: SmallVec::new(),
            }
        };

        for (i, val) in updates.iter().enumerate() {
            if i < field_names.len() {
                row.set(&field_names[i], val.clone());
            }
        }

        row.key = key;
        let plain = serialize_row(&row, table);
        let data = self.seal_value_bytes(&plain)?;
        Ok((row, data))
    }
}
