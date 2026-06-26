//! CAMAL-Bitcask — 成本感知自适应学习调优器
//!
//! 原理论文：SIGMOD/PACMMOD'24 "CAMAL: Cost-Aware Multi-Level Adaptive Learning
//! for LSM-tree Data Management" (Weiping Yu et al., 南洋理工大学)
//!
//! 本实现将 CAMAL 的自适应搜索框架适配到 Bitcask（行写列读）引擎：
//!   - 成本模型基于 Bitcask 物理特性（append 写、rotate 构建列索引、GC 全量重写）
//!   - 参数空间：region_size / gc_threshold / batch_buffer / flush_interval
//!   - 成本维度：写放大、读放大、空间放大
//!
//! 实现成熟度: [Partial]

pub mod cost_model;
pub mod params;
pub mod tuner;

// 统一导出所有公开类型
pub use cost_model::{CostEstimate, CostModel};
pub use params::{BitcaskParams, CostWeights, WorkloadProfile};
pub use tuner::{CamalSummary, CamalTuner, TuningSuggestion};

use std::collections::HashMap;
use std::sync::RwLock;

/// 全局 CAMAL 调优参数缓存（table -> BitcaskParams）
///
/// auto_tune 完成后将 best_params 写入此缓存，
/// 存储层（RegionManager / JournalWriter 等）可在 rotate/flush 时读取。
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static CAMAL_PARAMS: once_cell::sync::Lazy<RwLock<HashMap<String, BitcaskParams>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// H64 修复：记录最近一次写入的表名，使 get_latest_camal_params 返回确定结果。
/// HashMap 迭代顺序不确定，values().last() 会返回随机表的参数。
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static LATEST_CAMAL_TABLE: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

/// 将调优后的 best_params 存入全局缓存
///
/// 由 executor 层在 auto_tune 完成后调用。
pub fn store_camal_params(table: &str, params: BitcaskParams) {
    if let Ok(mut cache) = CAMAL_PARAMS.write() {
        cache.insert(table.to_string(), params);
    }
    // H64: 同步更新最近写入的表名，保证 get_latest_camal_params 确定性
    if let Ok(mut latest) = LATEST_CAMAL_TABLE.write() {
        *latest = Some(table.to_string());
    }
}

/// 读取指定表的 CAMAL 调优参数
///
/// 供存储层（RegionManager / JournalWriter）在 rotate/flush 时调用，
/// 以获取最新的调优结果并应用到运行时配置。
pub fn get_camal_params(table: &str) -> Option<BitcaskParams> {
    CAMAL_PARAMS
        .read()
        .ok()
        .and_then(|cache| cache.get(table).cloned())
}

/// 读取全局最新的 CAMAL 调优参数（任意表）
///
/// 供不持有 table 上下文的底层组件（如 RegionManager）使用，
/// 返回缓存中最后写入的一组参数。
///
/// H64 修复：之前用 HashMap::values().last()，迭代顺序不确定，
/// 现在通过 LATEST_CAMAL_TABLE 跟踪最近写入的表名，返回确定结果。
pub fn get_latest_camal_params() -> Option<BitcaskParams> {
    let table = LATEST_CAMAL_TABLE.read().ok().and_then(|t| t.clone())?;
    get_camal_params(&table)
}

#[cfg(test)]
mod tests;
