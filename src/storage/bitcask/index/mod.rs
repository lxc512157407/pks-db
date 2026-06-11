//! Bitcask 哈希索引模块
//!
//! 提供两种索引实现：
//! - [`Index`]：分片 seqlock 哈希索引（通用 key-value 场景）
//! - [`DirectIndex`]：直接数组索引（连续自增 i64 主键专用，O(1) 点查）

mod hash;
mod slot;
mod shard;
mod hash_index;
mod hash_index_write;
mod hash_index_batch;
mod direct_index;

pub use direct_index::DirectIndex;
pub use hash::hash_key;
pub use hash_index::{Index, ReplaceResult};

#[cfg(test)]
mod tests_hash;
#[cfg(test)]
mod tests_index;
#[cfg(test)]
mod tests_index_stress;
#[cfg(test)]
mod tests_direct;
