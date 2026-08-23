//! pks-learned-index — PKS-DB 学习索引域 crate（Plan34 S3-a4）
//!
//! 内容：learned_index（AdaptiveRouter 顶层）+ learned_index_helpers +
//! learned_index_pla（PLA/LIPP/HIRE/Walden/self-designing/tiny_model 全家）。
//! 根包 `src/storage/learned_index*.rs` shim 保持全库旧路径零改动。
//! 铁律：唯一跨域依赖 = pks-vector::quake_adaptive（workload predictor）。

pub mod storage;

pub use storage::{learned_index, learned_index_pla};
