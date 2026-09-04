//! Block persistence abstraction for TieredStore cold tier
//!
//! `TieredStore` is a pure in-memory data structure and has no I/O semantics.
//! `PaxTable` holds an optional `Arc<dyn BlockPersistence>` and calls it when
//! evicting Warm blocks to Cold or promoting Cold blocks back to Warm.
//!
//! ## table 维度（2026-08-06 补）
//!
//! 所有方法的首参数 `table: &str` 让后端实现能按表隔离存储：
//! - `LocalFileBlockPersistence`：`{data_dir}/cold/{table}/{block_idx}.blk`
//! - `ObjectStoreBlockPersistence`：`{prefix}/{table}/{block_idx}.blk`（S3 object key）
//! - `SharedWalBlockPersistence`：编码进 WAL key（`__cold_block__:{table}:{idx}`）
//! - 存算分离 RPC 转发（真身在根包 `distributed::tiered_rpc`，见 backends/mod.rs 注释）
//!
//! 这样不同表的块互不干扰，对象存储可按表前缀分区列出/清理。

use crate::tiered_store::warm_block::WarmBlock;

/// Handle returned by `write_block`, identifying the persisted block.
/// For SharedWal this is the raw LSN bytes; for LocalFile/ObjectStore it is the
/// file path / object key bytes. Opaque to the caller.
pub type BlockHandle = Vec<u8>;

/// Persistence backend for cold-tier blocks.
///
/// Implementations:
/// - [`crate::tiered_store::backends::LocalFileBlockPersistence`] — 块落到本地盘
/// - [`crate::tiered_store::backends::ObjectStoreBlockPersistence`] — S3/OSS/MinIO
/// - [`crate::distributed::block_persistence::SharedWalBlockPersistence`] — 块进 SharedWal
/// - [`crate::tiered_store::backends::RemoteBlockPersistence`] — 存算分离 RPC 转发
pub trait BlockPersistence: Send + Sync {
    /// Persist a `WarmBlock`. Returns a handle that can be passed to `read_block`.
    ///
    /// `table` + `block_idx` 共同定位一个块；同一后端实例服务所有表。
    fn write_block(
        &self,
        table: &str,
        block_idx: usize,
        warm_block: &WarmBlock,
    ) -> Result<BlockHandle, String>;

    /// Read back a previously persisted block. Returns `None` if the block
    /// has been evicted from the persistence backend (e.g., WAL truncation).
    fn read_block(
        &self,
        table: &str,
        block_idx: usize,
        handle: &BlockHandle,
    ) -> Result<Option<WarmBlock>, String>;

    /// Delete a persisted block. Called when a cold block is promoted back
    /// to Warm/Hot and is no longer needed in cold storage.
    fn delete_block(
        &self,
        table: &str,
        block_idx: usize,
        handle: &BlockHandle,
    ) -> Result<(), String>;

    /// Look up the LSN for a previously persisted block, if known.
    /// 主要供 SharedWal 后端使用（handle = LSN）；本地盘/对象存储后端返回 None。
    /// Default implementation returns `None` (no LSN tracking).
    fn lsn_for(&self, _table: &str, _block_idx: usize) -> Option<u64> {
        None
    }

    /// List all persisted blocks for a table.
    ///
    /// Returns `(block_idx, handle)` pairs. Default returns error (unsupported).
    fn list_blocks(&self, table: &str) -> Result<Vec<(usize, BlockHandle)>, String> {
        let _ = table;
        Err("list_blocks not supported by this backend".into())
    }
}
