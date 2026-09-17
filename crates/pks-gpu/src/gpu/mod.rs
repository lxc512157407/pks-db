//! GPU 加速模块 — ash + Vulkan Compute Shader
//!
//! 论文支撑：
//! - FlashANNS (SIGMOD 2026): 分块加载 + 流水线，billion 级向量距离计算
//! - GPU-Native IVF-RaBitQ (SIGMOD 2026): GPU 原生距离计算
//! - SOTA GPU ANN (VLDB 2024): 并行图搜索
//!
//! 技术选型：ash (Khronos 官方 Rust Vulkan 绑定) + Vulkan Compute Shader
//! 信创合规：纯 Rust，无 CUDA 依赖，支持国产 GPU（摩尔线程、景嘉微）

#[cfg(feature = "gpu")]
mod buffer_ops;
pub mod buffer_pool;
#[cfg(feature = "gpu")]
mod context;
#[cfg(feature = "gpu")]
mod distance_gpu;
#[cfg(feature = "gpu")]
mod drop_impl;
mod executor;
mod executor_helpers;
pub mod fence_sync;
pub mod gpu_threshold_rl;
mod order_preserving_encode;
pub mod pipeline;
#[cfg(feature = "gpu")]
mod pipelined_distance;
mod public_api;
#[cfg(feature = "gpu")]
mod reduce_gpu;
#[cfg(feature = "gpu")]
mod scan_filter_gpu;
#[cfg(feature = "gpu")]
mod sm3_gpu;
#[cfg(feature = "gpu")]
mod sm_gpu;
pub mod thresholds;
#[cfg(feature = "gpu")]
mod topk_gpu;
pub mod types;

// Plan34 S2-1 随迁复活：原根包 src/storage/gpu/tests.rs 无 mod 声明（死文件），
// 随域迁入补挂载为本 crate 内嵌测试。
#[cfg(test)]
mod tests;

// ========================================================================
// 重导出：保持外部 API 完全不变
// ========================================================================

// 阈值与检测
pub use thresholds::GPU_SM3_HASH_THRESHOLD;
pub use thresholds::GPU_SM9_VERIFY_THRESHOLD;
pub use thresholds::{
    GPU_BM25_THRESHOLD, GPU_DISTANCE_THRESHOLD, GPU_INSERT_THRESHOLD, GPU_REDUCE_THRESHOLD,
    GPU_SCAN_BYTES_THRESHOLD, GPU_SCAN_THRESHOLD, GPU_SM2_VERIFY_THRESHOLD, is_gpu_available,
    set_crypto_gpu_thresholds, set_gpu_thresholds,
};

// 类型定义
pub use types::{
    BatchInsertInput, BatchInsertResult, Bm25BatchInput, Bm25BatchParams, ColumnFilterInput,
    FilterOp, FilterValue, GpuDistanceResult, ScanFilterResult,
};
// SM2/SM9 结果类型（types.rs 定义，无 feature 门控；门控在根包调用面）
pub use types::{Sm2MulResult, Sm9MulResult};

#[cfg(feature = "gpu")]
pub use types::GpuContext;

// 公共 API 函数
pub use public_api::{batch_bm25_score, batch_distance};
#[cfg(feature = "gpu")]
pub use public_api::{topk_min_k, TOPK_GPU_MIN_ELEMENTS};

#[cfg(feature = "gpu")]
pub use public_api::batch_bm25_score_gpu;

// SM 面 CPU fallback 的 GPU 上行入口（根包 sm_api_gpu.rs 消费；public_api 模块本身保持私有）
#[cfg(feature = "gpu")]
pub use public_api::with_gpu_lock;

// GpuExecutor trait 及实现
pub use executor::{CpuExecutor, GpuExecutor, GpuExecutorRouter};

#[cfg(feature = "gpu")]
pub use executor::GpuExecutorImpl;
