//! 成本模型：基于 Bitcask（行写列读）引擎的物理特性估算性能
//!
//! 核心公式：
//!   W(c) = w_write * C_write + w_read * C_read + w_space * C_space
//!
//! Bitcask 物理模型：
//!   写放大：append 1x + rotate 构建 0x + compact 重写存活数据
//!   读放大：Active 全扫描 + Sealed ZoneMap 裁剪 + 点查 1x
//!   空间放大：旧版本积累直到 GC 回收
//!
//! 实现成熟度: [Partial]

use serde::{Deserialize, Serialize};

use super::params::{BitcaskParams, CostWeights, WorkloadProfile};

/// 单次评估的成本结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostEstimate {
    /// 写放大（每次逻辑写产生的物理写次数）
    pub write_amp: f64,
    /// 读放大（每次逻辑读产生的物理 IO 次数）
    pub read_amp: f64,
    /// 空间放大（实际磁盘占用 / 有效数据量）
    pub space_amp: f64,
    /// 综合成本
    pub total_cost: f64,
    /// 使用的参数
    pub params: BitcaskParams,
}

/// 成本模型
pub struct CostModel {
    weights: CostWeights,
}

impl CostModel {
    pub fn new(weights: CostWeights) -> Self {
        CostModel { weights }
    }

    /// 估算给定 Bitcask 参数和工作负载下的成本
    pub fn estimate(&self, params: &BitcaskParams, wl: &WorkloadProfile) -> CostEstimate {
        let write_amp = self.estimate_write_amp(params, wl);
        let read_amp = self.estimate_read_amp(params, wl);
        let space_amp = self.estimate_space_amp(params, wl);

        let total_cost = self.weights.write_weight * wl.write_ratio * write_amp
            + self.weights.read_weight * wl.read_ratio * read_amp
            + self.weights.space_weight * space_amp;

        CostEstimate {
            write_amp,
            read_amp,
            space_amp,
            total_cost,
            params: params.clone(),
        }
    }

    /// 写放大模型
    ///
    /// Bitcask 写入路径：append(1x) + rotate(读全 region 构建索引，0 写) + compact(重写存活数据)
    ///
    /// write_amp = 1.0 (append)
    ///           + compact_freq * survival_ratio
    ///             where compact_freq = 1 / gc_threshold_regions
    ///             survival_ratio = 1 - update_frequency
    fn estimate_write_amp(&self, params: &BitcaskParams, wl: &WorkloadProfile) -> f64 {
        // append 基础开销恒为 1
        let base = 1.0;

        // compact 频率：gc_threshold_regions 越大，compact 越少
        // 每个 region 大小为 region_size_mb，数据总量 data_size
        // 总 region 数 = data_size / region_size_bytes
        let region_bytes = params
            .region_size_mb
            .saturating_mul(1024)
            .saturating_mul(1024);
        let total_regions = if region_bytes > 0 {
            wl.data_size as f64 / region_bytes as f64
        } else {
            1.0
        };
        // compact 次数 = 总 region 数 / gc_threshold（每 gc_threshold 个 region compact 一次）
        let compact_count = if params.gc_threshold_regions > 0 {
            total_regions / params.gc_threshold_regions as f64
        } else {
            total_regions
        };
        // 每条记录平均被 compact 重写的次数
        let compact_rewrite_per_record = if total_regions > 0.0 {
            compact_count / total_regions
        } else {
            0.0
        };
        // compact 时只重写存活数据（最新版本）
        let survival_ratio = 1.0 - wl.update_frequency.clamp(0.0, 0.95);

        // 写入缓冲区的影响：大缓冲减少 IO 次数（每次 flush 写更多数据）
        let batch_efficiency = if params.batch_buffer_kb == 0 {
            1.0
        } else {
            (256.0 / params.batch_buffer_kb as f64).max(0.3)
        };

        base + compact_rewrite_per_record * survival_ratio * batch_efficiency
    }

    /// 读放大模型
    ///
    /// Bitcask 读取路径分两种：
    ///   点查：hash → offset → 1 次 IO（放大 1x）
    ///   范围/过滤查：
    ///     Active region → 全扫描（放大 = region 内记录数）
    ///     Sealed region → ZoneMap 裁剪 + SortedFieldIndex 二分
    ///
    /// region_size 越大，Active 全扫描越慢
    fn estimate_read_amp(&self, params: &BitcaskParams, wl: &WorkloadProfile) -> f64 {
        let region_bytes = params
            .region_size_mb
            .saturating_mul(1024)
            .saturating_mul(1024);
        let record_size = (wl.key_size as u64) + (wl.value_size as u64) + 16; // 16 bytes overhead
        let records_per_region = region_bytes.checked_div(record_size).unwrap_or(1);

        // 点查读放大（恒为 1）
        let point_read_amp = 1.0;

        // Active region 全扫描读放大
        let active_scan_amp = records_per_region as f64;

        // Sealed region ZoneMap 裁剪后扫描的记录数
        // ZoneMap 裁剪率：region 越小，ZoneMap 越精确，裁剪越狠
        // region_size_mb 从 4MB 到 128MB，裁剪率从 5% 到 30%
        let zonemap_selectivity = {
            let base_rate = 0.10; // 基础 10%
            let size_factor = (params.region_size_mb as f64 / 64.0).min(2.0); // 大 region 裁剪差
            base_rate * size_factor
        };
        let sealed_scan_amp = records_per_region as f64 * zonemap_selectivity;

        // 混合读放大：按点查 vs 范围查询比例加权
        let point_ratio = 1.0 - wl.range_ratio;
        let active_ratio = 1.0 / (params.gc_threshold_regions.max(1) as f64 + 1.0); // Active 占比
        let sealed_ratio = 1.0 - active_ratio;

        point_ratio * point_read_amp
            + (1.0 - point_ratio)
                * (active_ratio * active_scan_amp + sealed_ratio * sealed_scan_amp)
    }

    /// 空间放大模型
    ///
    /// Bitcask 空间放大 = 实际磁盘 / 有效数据
    ///
    /// 旧版本在 compact 前一直占空间：
    ///   space_amp ≈ 1 + update_frequency * gc_threshold_regions
    ///
    /// gc_threshold 越大，旧版本积累越多，空间放大越大
    fn estimate_space_amp(&self, params: &BitcaskParams, wl: &WorkloadProfile) -> f64 {
        // 每次更新产生一个旧版本，直到 GC 回收
        // 平均旧版本数 = update_frequency * gc_threshold_regions
        let stale_multiplier = wl.update_frequency * params.gc_threshold_regions as f64;

        // 空间放大 = 有效数据(1.0) + 旧版本
        1.0 + stale_multiplier
    }
}
