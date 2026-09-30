//! SharedWal-backed `BlockPersistence` implementation for TieredStore cold tier.
//!
//! When a Warm block is evicted beyond the Warm budget, its serialized form is
//! appended to SharedWal as a single `WalOpType::ColdBlockEviction` entry.
//! The returned LSN is the "cold handle" — enough to locate the block via
//! `SharedWal::read_from(lsn)` later.

use parking_lot::RwLock;
use std::sync::Arc;

use crate::distributed::shared_wal::SharedWal;
use crate::storage::tiered_store::{BlockHandle, BlockPersistence, WarmBlock};
use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

/// Serialize a `WarmBlock` to bytes using postcard.
pub fn serialize_warm_block(block: &WarmBlock) -> Result<Vec<u8>, postcard::Error> {
    postcard::to_allocvec(block)
}

/// Deserialize bytes back into a `WarmBlock` using postcard.
pub fn deserialize_warm_block(bytes: &[u8]) -> Result<WarmBlock, postcard::Error> {
    postcard::from_bytes(bytes)
}

/// SharedWal-backed block persistence.
///
/// Each cold block is stored as a single `WalEntry` with `op_type = ColdBlockEviction`.
/// The `key` field carries `__cold_block__:{table}:{block_idx}`, and `data` carries
/// the postcard-serialized `WarmBlock`.
pub struct SharedWalBlockPersistence {
    wal: Arc<dyn SharedWal + Send + Sync + 'static>,
    /// (table, block_idx) → LSN mapping (in-memory index for fast lookup).
    /// In a real deployment this would be stored in a metadata table or
    /// separate index WAL stream.
    index: RwLock<std::collections::HashMap<(String, usize), u64>>,
}

impl SharedWalBlockPersistence {
    /// Create a new persistence layer backed by `wal`.
    pub fn new(wal: Arc<dyn SharedWal + Send + Sync + 'static>) -> Self {
        Self {
            wal,
            index: RwLock::new(std::collections::HashMap::new()),
        }
    }

    /// Look up the LSN for a previously persisted block, if known.
    pub fn lsn_for(&self, table: &str, block_idx: usize) -> Option<u64> {
        self.index
            .read()
            .get(&(table.to_string(), block_idx))
            .copied()
    }
}

impl BlockPersistence for SharedWalBlockPersistence {
    fn write_block(
        &self,
        table: &str,
        block_idx: usize,
        warm_block: &WarmBlock,
    ) -> Result<Vec<u8>, String> {
        let data = serialize_warm_block(warm_block).map_err(|e| format!("serialize: {e}"))?;
        // table → WalEntry.table（表名字段），block_idx → WalEntry.key（i64 定位）。
        // 这是 WalEntry 的原生字段语义，不需自定义字符串编码。
        let entry = WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::ColdBlockEviction,
            table.to_string(),
            block_idx as i64,
            data,
        );
        let lsns = self
            .wal
            .append(&[entry], crate::distributed::types::AckLevel::LeaderOnly)
            .map_err(|e| format!("wal append: {e}"))?;
        let lsn = lsns.into_iter().next().unwrap_or(0);
        self.index
            .write()
            .insert((table.to_string(), block_idx), lsn);
        Ok(lsn.to_le_bytes().to_vec())
    }

    fn read_block(
        &self,
        table: &str,
        block_idx: usize,
        handle: &BlockHandle,
    ) -> Result<Option<WarmBlock>, String> {
        // Decode LSN from handle (little-endian u64)
        let lsn = if handle.len() >= 8 {
            u64::from_le_bytes(handle[..8].try_into().unwrap_or_default())
        } else {
            // Fallback: try index lookup
            self.lsn_for(table, block_idx).unwrap_or(0)
        };

        if lsn == 0 {
            return Ok(None);
        }

        let entries = self
            .wal
            .read_from(lsn)
            .map_err(|e| format!("wal read_from: {e}"))?;
        // table 维度隔离：table 字段 + block_idx(key) 双重定位
        let entry = entries.into_iter().find(|e| {
            e.op_type == WalOpType::ColdBlockEviction
                && e.table == table
                && e.key == block_idx as i64
        });
        let entry = match entry {
            Some(e) => e,
            None => return Ok(None),
        };

        // 🟠-18.88 修复：冷→热迁移前校验 WAL 条目的 CRC32 校验和。
        // 原实现在写入时通过 WalEntry::new → shared_wal append 已计算 checksum，
        // 但读取路径从不验证——静默腐败会被直接 promote 到热区覆盖好数据。
        // verify_checksum() 在 checksum 不匹配时返回 false，映射为 Err 阻断迁移。
        if !entry.verify_checksum() {
            return Err(pks_common::i18n::msg(
                "cold block checksum mismatch: table={0} block_idx={1} lsn={2} — data may be corrupt in the cold tier, migration refused",
                &[table, &block_idx.to_string(), &lsn.to_string()],
            ));
        }

        match deserialize_warm_block(&entry.data) {
            Ok(mut block) => {
                block.last_access = Some(std::time::Instant::now());
                Ok(Some(block))
            }
            Err(e) => Err(format!("deserialize: {e}")),
        }
    }

    fn delete_block(
        &self,
        table: &str,
        block_idx: usize,
        _handle: &BlockHandle,
    ) -> Result<(), String> {
        // 🟡-2 修复（batch 07 审计）：明确责任边界。
        // 本方法仅移除内存索引（(table, block_idx) → LSN 映射），不截断 WAL。
        // 原因：WAL 是全局追加日志，被多个 block/snapshot 条目共享引用；
        // 只有当**同一 LSN 对应的所有 block** 都被删除后，才可安全 truncate。
        // 该全局判断由外部 `SharedWal::truncate()` 负责（它扫描所有 block
        // 索引的 alive 集合计算 truncate_point），本方法不掌握全局视图。
        self.index.write().remove(&(table.to_string(), block_idx));
        Ok(())
    }

    fn lsn_for(&self, table: &str, block_idx: usize) -> Option<u64> {
        self.index
            .read()
            .get(&(table.to_string(), block_idx))
            .copied()
    }

    fn list_blocks(&self, table: &str) -> Result<Vec<(usize, BlockHandle)>, String> {
        let index = self.index.read();
        let mut result = Vec::new();
        for ((t, idx), lsn) in index.iter() {
            if *t == table {
                result.push((*idx, lsn.to_le_bytes().to_vec()));
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distributed::shared_wal::PalfWal;

    #[test]
    fn serialize_roundtrip() {
        let block = WarmBlock {
            block_idx: 0,
            compressed_columns: vec![],
            raw_columns: vec![],
            keys: vec![1, 2, 3],
            deleted: vec![false, false, false],
            row_count: 3,
            original_size: 1024,
            compressed_size: 256,
            last_access: Some(std::time::Instant::now()),
        };
        let bytes = serialize_warm_block(&block).unwrap();
        let decoded = deserialize_warm_block(&bytes).unwrap();
        assert_eq!(decoded.block_idx, block.block_idx);
        assert_eq!(decoded.keys, block.keys);
        assert_eq!(decoded.row_count, block.row_count);
    }

    #[test]
    fn shared_wal_write_and_read() {
        let wal: Arc<dyn SharedWal + Send + Sync> = Arc::new(PalfWal::new(1, true));
        let persistence = SharedWalBlockPersistence::new(Arc::clone(&wal));

        let block = WarmBlock {
            block_idx: 42,
            compressed_columns: vec![],
            raw_columns: vec![],
            keys: vec![10, 20],
            deleted: vec![false, true],
            row_count: 2,
            original_size: 512,
            compressed_size: 128,
            last_access: Some(std::time::Instant::now()),
        };

        let handle = persistence.write_block("test_table", 42, &block).unwrap();
        let loaded = persistence.read_block("test_table", 42, &handle).unwrap();
        assert!(loaded.is_some());
        let loaded = loaded.unwrap();
        assert_eq!(loaded.block_idx, 42);
        assert_eq!(loaded.keys, vec![10, 20]);
    }

    #[test]
    fn read_missing_returns_none() {
        let wal: Arc<dyn SharedWal + Send + Sync> = Arc::new(PalfWal::new(1, true));
        let persistence = SharedWalBlockPersistence::new(wal);
        let empty_handle: Vec<u8> = Vec::new();
        let result = persistence
            .read_block("test_table", 99, &empty_handle)
            .unwrap();
        assert!(result.is_none());
    }
}
