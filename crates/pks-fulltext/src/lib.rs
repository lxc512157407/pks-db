//! pks-fulltext — PKS-DB 全文检索域（Plan34 S2-4 自根包迁入）。
//!
//! 内容：bm25（index/rrf/predictor 纯算法）+ tokenizer（自适应分词）。
//! 模块树保嵌套（`storage::bm25`/`storage::tokenizer` 语义面），
//! 根包 `src/storage/bm25/mod.rs`、`src/storage/tokenizer/mod.rs` 留薄
//! re-export 门面，全库 `crate::storage::bm25::`/`tokenizer::` 引用零改动。
//!
//! HybridSearcher（bm25/hybrid.rs）依赖根包 vector 域，留根包 S3 随
//! pks-vector 归位；bm25/tests.rs（引 hybrid）与 bench 死文件同留根。

pub mod bm25;
pub mod tokenizer;
