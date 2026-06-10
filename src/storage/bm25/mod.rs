/// BM25 全文检索引擎 + RRF 混合融合
///
/// 自研实现，零外部依赖。基于以下论文：
/// - BM25 (Okapi): Robertson & Zaragoza, 2009
/// - BM25L/BM25+: Lv & Zhai, CIKM 2011（长度归一化改进）
/// - BM25F: Robertson et al.（多字段加权）
/// - RRF: Cormack et al., SIGIR 2009（混合融合 SOTA 2024-2026）
/// - LAI: Das & Ray, arXiv:2508.03471（查询负载预测 + 自适应索引）
/// - LITune: Wang et al., SIGMOD 2025（RL 自动调优参数）
///
/// 架构：
///   TextIndex ──→ BM25 评分 ──→ top-K 稀疏结果
///   HNSW Index ──→ 向量搜索 ──→ top-K 稠密结果
///   HybridSearcher ──→ RRF 融合 ──→ 最终结果
///                    └→ 自适应路由（pre-filter / post-filter / fusion）
///                    └→ 查询负载预测（简化 LAI）
///
/// 子模块：
/// - index: BM25 倒排索引核心（TextPostingIndex / Bm25Params / Bm25Variant）
/// - rrf: RRF 融合算法 + 混合查询模式选择
/// - hybrid: 混合搜索引擎（BM25 + HNSW + RRF）
/// - predictor: 查询负载预测器

mod index;
mod rrf;
mod hybrid;
mod predictor;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod bench;

// 重导出公共类型和函数，保持外部接口不变
pub use index::{Bm25Params, Bm25Variant, TextPostingIndex};
pub use rrf::{auto_select_mode, reciprocal_rank_fusion, HybridMode, HybridResult, RrfParams};
pub use hybrid::HybridSearcher;
pub use predictor::QueryPredictor;
