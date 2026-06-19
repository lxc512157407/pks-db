//! HNSW 内部操作方法（拆分自 hnsw.rs）
//!
//! 包含：贪心搜索、层搜索、邻居链接、邻居选择、压缩、批量搜索等核心算法实现。
//!
//! 性能优化：
//! - 用 bitset（Vec<u64>）替代 HashSet，避免哈希表开销
//! - link_neighbors 避免 clone，直接索引操作
//! - search_layer 避免 .cloned()，直接引用邻居列表

mod bitset;
mod bitset_helpers;
mod compact;

pub(crate) use bitset::BitSet;
