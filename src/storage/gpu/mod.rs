//! GPU 加速模块 — Plan34 S2-1 后的根包侧布局
//!
//! GPU 域已整体迁出 `pks_gpu`（crates/pks-gpu：Vulkan 管线/GpuExecutor
//! 路由/动态阈值/RL 调优/shader 编译），本模块为其薄 re-export 门面，
//! 保持全库 `crate::storage::gpu::` 引用零改动。
//!
//! SM 面（crypto-gm 门控的 batch_sm2_scalar_mul/batch_sm3_hash/
//! batch_sm9_scalar_mul）留根包 `sm_api_gpu.rs`：其 CPU 回退依赖根包
//! crypto 域（U256/Sm2Curve/Fp/Sm3Hash），pks-gpu 不可反向依赖（#2 破环）。

pub use pks_gpu::gpu::*;

#[cfg(feature = "crypto-gm")]
mod sm_api_gpu;
#[cfg(feature = "crypto-gm")]
pub use sm_api_gpu::{batch_sm2_scalar_mul, batch_sm3_hash, batch_sm9_scalar_mul};
