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
//
// BATCH15-⚪-3.1: 审计报告指出 6 种 learned index 实现缺乏统一 trait。
// 经源码核验：当前确实无 `LearnedIndex` trait，各实现独立暴露 `train()`/`lookup()`/`predict()`。
// 这是有意设计——不同论文的 API 差异较大（如 HIRE 需要 keys 参数、SelfDesigning 返回 Option），
// 统一 trait 会引入大量 enum 或 associated type，增加复杂度而不带来实际收益。
// 未来若需动态切换索引类型，应在调用层（如 SortedIndex）封装策略模式，
// 而非在索引实现层强制统一接口。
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

// 测试接线：以下模块历史上以 `crate::` 绝对路径风格写好但未接线（孤儿），
// 导致 hire/lipp/self_designing/tiny_model/walden 长期 0% 覆盖。统一接为 cfg(test) 子模块。
#[cfg(test)]
mod learned_index_hire_tests;
#[cfg(test)]
mod learned_index_lipp_tests;
#[cfg(test)]
mod learned_index_pla_tests;
#[cfg(test)]
mod learned_index_tests;
#[cfg(test)]
mod learned_index_tiny_model_tests;
#[cfg(test)]
mod learned_index_walden_tests;
#[cfg(test)]
mod storage_learned_index_tests;

// ── 断链测试接回（CR-2026-09-06-OrphanResurrection）──

#[cfg(test)]
#[path = "hire_tests.rs"]
mod hire_tests;
#[cfg(test)]
#[path = "learned_index_self_designing_walden_boundary_tests.rs"]
mod learned_index_self_designing_walden_boundary_tests;
