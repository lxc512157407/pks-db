//! StorageBackend 存储契约 trait + 列块/NullMask 辅助类型
//!
//! 自 src/storage/pks_backend/mod.rs:430-999 平移（Plan34 S3-b）。

use std::collections::HashMap;

pub use columns::{ChunkColumn, RangeBound, RangeHint, SealedRegionMeta};
pub use nullmask::NullMask;
pub use storage_trait::StorageBackend;
pub use varlen::VarLenBuffer;
pub use varlen::values_to_compact;

mod columns;
mod nullmask;
mod storage_trait;
mod varlen;

#[cfg(test)]
mod tests;
