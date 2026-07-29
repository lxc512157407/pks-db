//! Bitcask 哈希索引模块
//!
//! 提供两种索引实现：
//! - [`Index`]：分片 seqlock 哈希索引（通用 key-value 场景）
//! - [`DirectIndex`]：直接数组索引（连续自增 i64 主键专用，O(1) 点查）

mod direct_index;
mod hash;
mod hash_index;
mod hash_index_batch;
mod hash_index_write;
mod hash_index_write_helpers;
mod partitioned;
mod shard;
mod slot;

pub use direct_index::DirectIndex;
pub use hash::hash_key;
pub use hash_index::{Index, ReplaceResult};
pub(crate) use partitioned::{PartitionedIndex, thread_shard_index};
