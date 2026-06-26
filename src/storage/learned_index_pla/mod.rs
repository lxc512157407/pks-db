//! 实现成熟度: [Partial]
//!
// ========================================================================
// 学习索引增强模块 (多论文实现)
//
// 模块拆分：
// - pla:         分段线性学习索引 (DobLIX VLDB 2025 + ALEX SIGMOD 2020)
// - lipp:        LIPP 快速路径索引 (SIGMOD 2021)
// - hire:        HIRE 混合索引 + 自适应路由 (HIRE 2025 / SIGMOD 2026)
// - walden:      WALDEN 工作负载感知索引 (2026)
// - tiny_model:  TinyInferenceModel 轻量推理模型 (SRM 蒸馏优化)
// - self_designing: Self-Designing 自动索引选择器 (SIGMOD 2026)
// ========================================================================

pub mod hire;
pub mod lipp;
pub mod pla;
pub mod self_designing;
pub mod tiny_model;
pub mod walden;

// ---- PLA 分段线性索引 ----
pub use pla::{LinearSegment, PiecewiseLinearIndex};

// ---- LIPP 快速路径索引 ----
pub use lipp::LippIndex;

// ---- HIRE 混合索引 + 路由 ----
pub use hire::{HireIndex, HybridIndexRouter, IndexStrategy};

// ---- Self-Designing 自动索引选择 ----
pub use self_designing::{IndexType, SelfDesigningIndex};

// ---- TinyInferenceModel 轻量推理 ----
pub use tiny_model::TinyInferenceModel;

// ---- WALDEN 工作负载感知索引 ----
pub use walden::WaldenIndex;
