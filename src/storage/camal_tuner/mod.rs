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

/// S-3 FIXED: 实例级 CAMAL 调优参数缓存 — 支持多实例隔离
///
/// auto_tune 完成后将 best_params 写入此缓存，
/// 存储层（RegionManager / JournalWriter 等）可在 rotate/flush 时读取。
pub struct CamalParamsCache {
    /// table -> BitcaskParams 映射
    params: RwLock<HashMap<String, BitcaskParams>>,
    /// H64 修复：记录最近一次写入的表名，使 get_latest_camal_params 返回确定结果
    latest_table: RwLock<Option<String>>,
}

impl Default for CamalParamsCache {
    fn default() -> Self {
        Self {
            params: RwLock::new(HashMap::new()),
            latest_table: RwLock::new(None),
        }
    }
}

impl CamalParamsCache {
    /// 创建新的 CAMAL 参数缓存
    pub fn new() -> Self {
        Self::default()
    }

    /// 将调优后的 best_params 存入缓存
    ///
    /// 由 executor 层在 auto_tune 完成后调用。
    pub fn store_camal_params(&self, table: &str, params: BitcaskParams) {
        if let Ok(mut cache) = self.params.write() {
            cache.insert(table.to_string(), params);
        }
        // H64: 同步更新最近写入的表名，保证 get_latest_camal_params 确定性
        if let Ok(mut latest) = self.latest_table.write() {
            *latest = Some(table.to_string());
        }
    }

    /// 读取指定表的 CAMAL 调优参数
    ///
    /// 供存储层（RegionManager / JournalWriter）在 rotate/flush 时调用，
    /// 以获取最新的调优结果并应用到运行时配置。
    pub fn get_camal_params(&self, table: &str) -> Option<BitcaskParams> {
        self.params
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
    pub fn get_latest_camal_params(&self) -> Option<BitcaskParams> {
        let table = self.latest_table.read().ok().and_then(|t| t.clone())?;
        self.get_camal_params(&table)
    }
}

// ============ 全局单例（向后兼容） ============
// S-3 NOTE: 保留全局实例以支持现有API，新代码应通过CamalParamsCache实例调用

static GLOBAL_CAMAL_CACHE: once_cell::sync::Lazy<CamalParamsCache> =
    once_cell::sync::Lazy::new(CamalParamsCache::new);

/// 全局 CAMAL 参数缓存访问器（向后兼容）
pub fn global_camal_cache() -> &'static CamalParamsCache {
    &GLOBAL_CAMAL_CACHE
}

/// 将调优后的 best_params 存入全局缓存（全局函数，向后兼容）
///
/// 由 executor 层在 auto_tune 完成后调用。
pub fn store_camal_params(table: &str, params: BitcaskParams) {
    GLOBAL_CAMAL_CACHE.store_camal_params(table, params);
}

/// 读取指定表的 CAMAL 调优参数（全局函数，向后兼容）
///
/// 供存储层（RegionManager / JournalWriter）在 rotate/flush 时调用，
/// 以获取最新的调优结果并应用到运行时配置。
pub fn get_camal_params(table: &str) -> Option<BitcaskParams> {
    GLOBAL_CAMAL_CACHE.get_camal_params(table)
}

/// 读取全局最新的 CAMAL 调优参数（任意表）（全局函数，向后兼容）
///
/// 供不持有 table 上下文的底层组件（如 RegionManager）使用，
/// 返回缓存中最后写入的一组参数。
///
/// H64 修复：之前用 HashMap::values().last()，迭代顺序不确定，
/// 现在通过 LATEST_CAMAL_TABLE 跟踪最近写入的表名，返回确定结果。
pub fn get_latest_camal_params() -> Option<BitcaskParams> {
    GLOBAL_CAMAL_CACHE.get_latest_camal_params()
}

#[cfg(test)]
mod tests;
