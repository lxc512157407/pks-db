//! pks-vector — PKS-DB 向量检索域（Plan34 S3-a1 自根包迁入）。
//!
//! 内容：vector 全树（HNSW/DiskANN/IVF/SQ/自适应路由/transql/svfusion）
//! 加 diskann + quotient_filter + hnsw_persist（同批并入，生产消费者仅
//! 本域与 executor::vector_ops）。根包 `src/storage/vector/mod.rs` 等
//! 留薄 re-export 门面，全库 `crate::storage::vector::` 引用零改动。
//!
//! DistanceMetric 经 pks_common::types（S1 下沉），域内原 re-export 不变。
//! `storage::` 嵌套层保留（vector/mod.rs 内部 cfg 门控与相对引用原样）。

#[allow(unused_imports)]
mod storage;

pub use storage::vector;
pub use storage::diskann;
pub use storage::quotient_filter;
#[cfg(feature = "vector-search")]
pub use storage::hnsw_persist;
// bm25 hybrid（Plan34 S3 尾批归位）：mod storage 私有，符号直转对外
#[cfg(feature = "vector-search")]
pub use storage::bm25::HybridSearcher;
// BATCH-42-🔴-1：自学习快照类型公开再导出（learning_persist 落盘/恢复用）
#[cfg(feature = "vector-search")]
pub use storage::vector::self_learning::SelfLearningSnapshot;
