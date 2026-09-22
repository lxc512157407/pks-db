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
#[cfg(test)]
mod partitioned_tests;
mod shard;
mod slot;

pub use direct_index::DirectIndex;
pub use hash::hash_key;
pub use hash::hash_key_seeded;
pub use hash_index::{Index, ReplaceResult};
pub(crate) use partitioned::{PartitionedIndex, thread_shard_index};

// ── 断链测试接回（CR-2026-09-06-OrphanResurrection）──

#[cfg(test)]
#[path = "tests_direct.rs"]
mod tests_direct;
#[cfg(test)]
#[path = "tests_hash.rs"]
mod tests_hash;
#[cfg(test)]
mod write_helpers_tests;
#[cfg(test)]
#[path = "tests_index.rs"]
mod tests_index;
#[cfg(test)]
#[path = "tests_index_stress.rs"]
mod tests_index_stress;
#[cfg(test)]
mod slot_shard_tests;
