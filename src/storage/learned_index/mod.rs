//! 根包 shim（Plan34 S3-a4）：learned_index（散件+helpers）已迁 crates/pks-learned-index。
//! 散件项（QueryType/IndexType/IndexRecommendation 等）+ helpers（AdaptiveRouter/QueryRoute）
//! 合并目录 shim，保持全库 crate::storage::learned_index:: 零改动。
pub use pks_learned_index::learned_index::*;
