//! Block persistence abstraction for TieredStore cold tier
//!
//! `TieredStore` is a pure in-memory data structure and has no I/O semantics.
//! `PaxTable` holds an optional `Arc<dyn BlockPersistence>` and calls it when
//! evicting Warm blocks to Cold or promoting Cold blocks back to Warm.

use crate::storage::tiered_store::warm_block::WarmBlock;

/// Handle returned by `write_block`, identifying the persisted block.
/// For SharedWal this is the raw LSN bytes; for other backends it can be any
/// opaque location token.
pub type BlockHandle = Vec<u8>;

/// Persistence backend for cold-tier blocks.
///
/// Implementations:
/// - [`crate::distributed::block_persistence::SharedWalBlockPersistence`] — store cold blocks in SharedWal
/// - future: disk file backend, remote object store, etc.
pub trait BlockPersistence: Send + Sync {
    /// Persist a `WarmBlock`. Returns a handle that can be passed to `read_block`.
    fn write_block(&self, block_idx: usize, warm_block: &WarmBlock) -> Result<BlockHandle, String>;

    /// Read back a previously persisted block. Returns `None` if the block
    /// has been evicted from the persistence backend (e.g., WAL truncation).
    fn read_block(&self, block_idx: usize, handle: &BlockHandle) -> Result<Option<WarmBlock>, String>;

    /// Delete a persisted block. Called when a cold block is promoted back
    /// to Warm/Hot and is no longer needed in cold storage.
    fn delete_block(&self, block_idx: usize, handle: &BlockHandle) -> Result<(), String>;

    /// Look up the LSN for a previously persisted block, if known.
    /// Default implementation returns `None` (no LSN tracking).
    fn lsn_for(&self, _block_idx: usize) -> Option<u64> { None }
}
