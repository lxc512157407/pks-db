//! GPU 加速模块 — Plan34 S2-1/S2-2 后的根包侧布局
//!
//! GPU 域已整体迁出 `pks_gpu`（crates/pks-gpu：Vulkan 管线/GpuExecutor
//! 路由/动态阈值/RL 调优/shader 编译），本模块为其薄 re-export 门面，
//! 保持全库 `crate::storage::gpu::` 引用零改动。
//!
//! SM 面（crypto-gm 门控的 batch_sm2_scalar_mul/batch_sm3_hash/
//! batch_sm9_scalar_mul）S2-2 随 crypto 域迁入 pks-crypto
//!（sm_api_gpu.rs：CPU 回退依赖 crypto 域内原语），此处继续转发，
//! storage 测试与 crypto_guard 的既有引用零改动。

pub use pks_gpu::gpu::*;

#[cfg(feature = "crypto-gm")]
pub use pks_crypto::crypto::{batch_sm2_scalar_mul, batch_sm3_hash, batch_sm9_scalar_mul};
