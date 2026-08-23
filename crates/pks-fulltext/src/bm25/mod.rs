//! BM25 全文检索引擎 + RRF 混合融合（Plan34 S2-4 自根包 src/storage/bm25 迁入）
//!
//! 架构：
//!   TextIndex ──→ BM25 评分 ──→ top-K 稀疏结果
//!   HNSW Index ──→ 向量搜索 ──→ top-K 稠密结果   （HybridSearcher，留根包）
//!   HybridSearcher ──→ RRF 融合 ──→ 最终结果      （同上，依赖 vector 域）
//!
//! 子模块：
//! - index: BM25 倒排索引核心（TextPostingIndex / Bm25Params / Bm25Variant）
//! - rrf: RRF 融合算法 + 混合查询模式选择
//! - predictor: 查询负载预测器
//!
//! hybrid.rs / tests.rs / bench*.rs（依赖根包 vector 域或 hybrid）留根包
//! src/storage/bm25/，S3 随 pks-vector 归位。

mod index;
mod predictor;
mod rrf;

pub use index::{Bm25Params, Bm25Variant, TextPostingIndex};
pub use index::{effective_b, effective_k1, set_runtime_b, set_runtime_k1};
pub use predictor::QueryPredictor;
pub use rrf::{HybridMode, HybridResult, RrfParams, auto_select_mode, reciprocal_rank_fusion};
