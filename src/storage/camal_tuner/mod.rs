//! CAMAL-Bitcask — 成本感知自适应学习调优器
//!
//! 原理论文：SIGMOD/PACMMOD'24 "CAMAL: Cost-Aware Multi-Level Adaptive Learning
//! for LSM-tree Data Management" (Weiping Yu et al., 南洋理工大学)
//!
//! 本实现将 CAMAL 的自适应搜索框架适配到 Bitcask（行写列读）引擎：
//!   - 成本模型基于 Bitcask 物理特性（append 写、rotate 构建列索引、GC 全量重写）
//!   - 参数空间：region_size / gc_threshold / batch_buffer / flush_interval
//!   - 成本维度：写放大、读放大、空间放大

pub mod cost_model;
pub mod params;
pub mod tuner;

// 统一导出所有公开类型
pub use cost_model::{CostEstimate, CostModel};
pub use params::{BitcaskParams, CostWeights, WorkloadProfile};
pub use tuner::{CamalSummary, CamalTuner, TuningSuggestion};

#[cfg(test)]
mod tests;
