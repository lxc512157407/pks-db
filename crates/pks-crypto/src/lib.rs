//! pks-crypto — PKS-DB 国密密码域（Plan34 S2-2 自根包 src/crypto 整域迁入）。
//!
//! 模块树保嵌套（`crypto::` 在本 crate 根下），域内 `crate::crypto::` 自引用
//! 零改动。根包 `src/crypto/mod.rs` 留薄 re-export 门面，全库
//! `crate::crypto::` 引用零改动。
//!
//! #2 环终态：本 crate → pks-gpu 单向依赖（GPU 阈值/RL 遥测/SM 面批量
//! 计算 GPU 分支）；SM 面 CPU fallback（sm_api_gpu.rs）随域迁入，
//! 不再依赖根包。

// 域内 39 处 `crate::error::` 引用经此 re-export 零改动解析；
// `crate::PksResult` 裸根路径（sm9/hash.rs 等）同样经根 re-export 解析，
// 与根包 lib.rs 的 `pub use error::{PksError, PksResult}` 同构。
pub use pks_common::error;
pub use pks_common::error::{PksError, PksResult};

pub mod crypto;
