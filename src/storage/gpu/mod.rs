/// GPU 加速模块 — ash + Vulkan Compute Shader
///
/// 论文支撑：
/// - FlashANNS (SIGMOD 2026): 分块加载 + 流水线，billion 级向量距离计算
/// - GPU-Native IVF-RaBitQ (SIGMOD 2026): GPU 原生距离计算
/// - SOTA GPU ANN (VLDB 2024): 并行图搜索
///
/// 技术选型：ash (Khronos 官方 Rust Vulkan 绑定) + Vulkan Compute Shader
/// 信创合规：纯 Rust，无 CUDA 依赖，支持国产 GPU（摩尔线程、景嘉微）

pub mod thresholds;
pub mod types;
mod context;
mod buffer_ops;
mod drop_impl;
mod distance_gpu;
mod topk_gpu;
mod sm_gpu;
mod sm3_gpu;
mod public_api;
mod executor;
mod tests;

// ========================================================================
// 重导出：保持外部 API 完全不变
// ========================================================================

// 阈值与检测
pub use thresholds::{
    GPU_DISTANCE_THRESHOLD, GPU_BM25_THRESHOLD, GPU_SCAN_THRESHOLD, GPU_INSERT_THRESHOLD,
    set_gpu_thresholds, is_gpu_available,
};

// 类型定义
pub use types::{
    GpuDistanceResult, GpuContext, Sm2MulResult, Sm9MulResult,
    Bm25BatchInput, Bm25BatchParams,
    FilterOp, FilterValue, ColumnFilterInput, ScanFilterResult,
    BatchInsertInput, BatchInsertResult,
};

// 公共 API 函数
pub use public_api::{
    batch_distance, batch_sm2_scalar_mul, batch_sm9_scalar_mul,
    batch_sm3_hash, batch_bm25_score,
};

#[cfg(feature = "gpu")]
pub use public_api::batch_bm25_score_gpu;

// GpuExecutor trait 及实现
pub use executor::{GpuExecutor, CpuExecutor, GpuExecutorRouter};

#[cfg(feature = "gpu")]
pub use executor::GpuExecutorImpl;
