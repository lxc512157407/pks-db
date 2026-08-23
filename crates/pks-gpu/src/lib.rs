//! pks-gpu — PKS-DB GPU 加速域（Plan34 S2-1）
//!
//! ash + Vulkan Compute Shader：向量距离/BM25/scan/reduce/topk 的 GPU 加速、
//! GpuExecutor 路由（CPU/GPU 自动切换）、动态阈值与 RL 调优、SM 面的
//! Vulkan 管线（sm_gpu/sm3_gpu——仅管线，SM CPU fallback 留根包）。
//!
//! 依赖纪律：不依赖任何 pks-* 业务 crate（破 #2 环的 crypto↔gpu 方向）。
//! crypto-gm 门控的 SM 计算 API（依赖根包 crypto 的 CPU 回退）在根包
//! src/storage/sm_api_gpu.rs，经 `crate::storage::gpu::` 原 API 面零改动。
//!
//! 论文支撑：
//! - FlashANNS (SIGMOD 2026): 分块加载 + 流水线，billion 级向量距离计算
//! - GPU-Native IVF-RaBitQ (SIGMOD 2026): GPU 原生距离计算
//! - SOTA GPU ANN (VLDB 2024): 并行图搜索
//!
//! 信创合规：纯 Rust，无 CUDA 依赖，支持国产 GPU（摩尔线程、景嘉微）

pub mod gpu;
pub use gpu::*;
