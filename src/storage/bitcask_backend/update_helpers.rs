/// Bitcask 后端更新操作的辅助方法
///
/// 从 update.rs 提取的事务快照保存、二进制行组装等内部辅助方法，
/// 控制文件长度（铁律 2）。
use crate::error::{PksError, PksResult};
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::deserialize_row_with_graph;
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::pks_backend::{CompactValue, Row};
use smallvec::SmallVec;

impl BitcaskBackend {
    /// 保存旧值快照到显式事务；未传 txn_id 时写入所有活跃事务。
    ///
    /// 直接 StorageBackend API 没有 txn 上下文参数，因此 begin 后的 update/delete
    /// 需要通过活跃事务集合补齐快照归属；无活跃事务时自然跳过。
    pub(crate) fn save_to_snapshot(
        &self,
        table: &str,
        key: i64,
        old_bytes: &[u8],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let snapshot_key = format!("{}\x00{}", table, key);
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        for (id, txn) in txns.iter_mut() {
            let explicit_match = txn_id.is_some_and(|target| target == id);
            if (txn_id.is_none() || explicit_match)
                && txn.status == crate::storage::pks_backend::TransactionStatus::Active
                && !txn.snapshot.contains_key(&snapshot_key)
            {
                txn.snapshot
                    .insert(snapshot_key.clone(), old_bytes.to_vec());
            }
        }
        Ok(())
    }

    /// A76: 为事务保存插入记录快照（rollback 时删除该行）
    ///
    /// snapshot_key 格式 `insert:{table}\x00{key}`，old_bytes 为空。
    /// 未传 txn_id 时写入所有活跃事务，以支持直接 StorageBackend API。
    pub(crate) fn save_insert_to_snapshot(
        &self,
        table: &str,
        key: i64,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        // 快路径：无活跃事务时直接返回，不获取写锁
        {
            let txns = self
                .transactions
                .read()
                .map_err(|_| PksError::DatabaseError("事务读锁获取失败".into()))?;
            if txns.is_empty() {
                return Ok(());
            }
        }

        let snapshot_key = format!("insert:{}\x00{}", table, key);
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("事务锁获取失败".into()))?;

        for (id, txn) in txns.iter_mut() {
            let explicit_match = txn_id.is_some_and(|target| target == id);
            if (txn_id.is_none() || explicit_match)
                && txn.status == crate::storage::pks_backend::TransactionStatus::Active
                && !txn.snapshot.contains_key(&snapshot_key)
            {
                txn.snapshot.insert(snapshot_key.clone(), Vec::new());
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
        let field_names = get_field_names(table, &self.entity_graph_arc());
        let mut row = if let Some(bytes) = old_bytes {
            deserialize_row_with_graph(bytes, table, &self.entity_graph_arc()).unwrap_or_else(
                || Row {
                    key,
                    field_names: field_names.clone(),
                    values: SmallVec::new(),
                },
            )
        } else {
            // 行不存在时按 schema 构造空行：field_names 与 values 必须等长，
            // 否则后续 Row::set 按索引写入 values 会越界 panic。
            let values = field_names.iter().map(|_| CompactValue::Null).collect();
            Row {
                key,
                field_names: field_names.clone(),
                values,
            }
        };

        for (i, val) in updates.iter().enumerate() {
            if i < field_names.len() {
                row.set(&field_names[i], val.clone());
            }
        }

        row.key = key;
        let plain = self.serialize_row_for_table(&row, table);
        let data = self.seal_value_bytes(&plain)?;
        Ok((row, data))
    }
}
