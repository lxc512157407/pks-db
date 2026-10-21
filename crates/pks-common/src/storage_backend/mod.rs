//! StorageBackend 存储契约 trait + 列块/NullMask 辅助类型
//!
//! 自 src/storage/pks_backend/mod.rs:430-999 平移（Plan34 S3-b）。

use std::collections::HashMap;

pub use columns::{ChunkColumn, ColumnarChunk, NumericOrStr, RangeBound, RangeHint, SealedRegionMeta};
pub use gin_probe::{
    gin_canonical_key, gin_keys_for_compact, gin_keys_for_row, gin_row_may_match, GinProbe,
};
pub use nullmask::NullMask;
pub use storage_trait::{ColumnarChunkIter, StorageBackend};
pub use varlen::VarLenBuffer;
pub use varlen::values_to_compact;

mod columns;
mod gin_probe;
mod nullmask;
mod storage_trait;
mod varlen;

#[cfg(test)]
mod tests;
