//! 访问热度预测器（自 hot_region.rs 1:1 下沉）：HeatPredictor。

//! 热区 ref+TTL 核心机制 + 学习率预测
//!
//! ## 设计目标
//!
//! 替代 MVCC 版本链，用更简单的 ref+TTL 实现冷热自动分离：
//! - 读写不互斥（读只 +1 ref，写只 append 新版本）
//! - TTL 到期 + ref==0 → 自动旋转到冷区（pax 列存）
//! - 冷→热自动提升（读 miss 冷区 → 拉回热区）
//! - 学习率 EWMA 预测访问频率，自适应调整 TTL
//!
//! ## 核心数据结构
//!
//! - `HotEntryMeta`：per-key 元数据（ref_count + expires_at + EWMA freq）
//! - `HeatPredictor`：per-table 学习率预测器（动态 TTL + 淘汰统计）

use super::{
    DEFAULT_TTL_MS, EVICT_HIT_RATIO_TOO_HIGH, EVICT_HIT_RATIO_TOO_LOW, EWMA_ALPHA_MILLI,
    MAX_TTL_MS, MIN_TTL_MS, TTL_GROW_DIVISOR, TTL_GROW_FACTOR, TTL_SHRINK_DIVISOR,
    TTL_SHRINK_FACTOR,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// - 基于淘汰命中率反馈调优（淘汰后被再读 = TTL 太短）
pub struct HeatPredictor {
    /// 表级 EWMA 访问频率（定点数 freq * 1000）
    pub(crate) table_freq_ewma: AtomicU32,
    /// 动态 TTL 窗口（毫秒）。基于历史访问模式自适应。
    pub(crate) dynamic_ttl_ms: AtomicU64,
    /// 淘汰后又被读的次数（预测错误：TTL 设太短了）
    pub(crate) evict_hit_count: AtomicU64,
    /// 淘汰后未被读的次数（预测正确）
    pub(crate) evict_miss_count: AtomicU64,
    /// 反馈调优计数器（每 N 次淘汰后调整一次 TTL）
    pub(crate) feedback_counter: AtomicU32,
}

impl Default for HeatPredictor {
    fn default() -> Self {
        Self::new()
    }
}

impl HeatPredictor {
    pub fn new() -> Self {
        Self {
            table_freq_ewma: AtomicU32::new(0),
            dynamic_ttl_ms: AtomicU64::new(DEFAULT_TTL_MS),
            evict_hit_count: AtomicU64::new(0),
            evict_miss_count: AtomicU64::new(0),
            feedback_counter: AtomicU32::new(0),
        }
    }

    /// 记录表级访问（读或写命中热区）
    pub fn touch(&self) {
        let old = self.table_freq_ewma.load(Ordering::Acquire);
        let new = EWMA_ALPHA_MILLI + ((1000 - EWMA_ALPHA_MILLI) * old) / 1000;
        self.table_freq_ewma.store(new, Ordering::Release);
    }

    /// 获取当前动态 TTL（毫秒）
    pub fn ttl_ms(&self) -> u64 {
        self.dynamic_ttl_ms.load(Ordering::Acquire)
    }

    /// 表是否被判定为"热"（EWMA 频率超过阈值）
    ///
    /// 阈值 ≈ 0.5（定点 500）：意味着近期有较多访问
    pub fn is_hot(&self) -> bool {
        self.table_freq_ewma.load(Ordering::Acquire) >= 500
    }

    /// 记录一次淘汰事件，周期性反馈调优 TTL
    ///
    /// - `was_reaccessed`：true = 淘汰后又被读到（TTL 太短）；false = 未被再读（正确淘汰）
    pub fn record_eviction(&self, was_reaccessed: bool) {
        if was_reaccessed {
            self.evict_hit_count.fetch_add(1, Ordering::AcqRel);
        } else {
            self.evict_miss_count.fetch_add(1, Ordering::AcqRel);
        }

        // 每 50 次淘汰后调整一次 TTL
        let count = self.feedback_counter.fetch_add(1, Ordering::AcqRel) + 1;
        if count >= 50 {
            self.feedback_counter.store(0, Ordering::Release);
            self.adjust_ttl();
        }
    }

    /// 根据淘汰命中率调整 TTL
    fn adjust_ttl(&self) {
        let hits = self.evict_hit_count.load(Ordering::Acquire);
        let misses = self.evict_miss_count.load(Ordering::Acquire);
        let total = hits + misses;
        if total == 0 {
            return;
        }

        let hit_ratio_pct = ((hits * 100) / total) as u32;
        let current_ttl = self.dynamic_ttl_ms.load(Ordering::Acquire);

        let new_ttl = if hit_ratio_pct > EVICT_HIT_RATIO_TOO_HIGH {
            // 淘汰命中率太高 → TTL 太短 → 延长
            (current_ttl * TTL_GROW_FACTOR) / TTL_GROW_DIVISOR
        } else if hit_ratio_pct < EVICT_HIT_RATIO_TOO_LOW {
            // 淘汰命中率太低 → TTL 太长 → 缩短
            (current_ttl * TTL_SHRINK_DIVISOR) / TTL_SHRINK_FACTOR
        } else {
            // 🟠-17.17 修复：命中率在合理范围，不调整 TTL——但仍需清零计数器！
            // 原先此处直接 return 不清零，计数器单调递增（record_eviction 的 fetch_add），
            // 百万次后新访问模式被历史数据淹没 → TTL 永不调整（自适应退化）。
            self.evict_hit_count.store(0, Ordering::Release);
            self.evict_miss_count.store(0, Ordering::Release);
            return;
        };

        let clamped = new_ttl.clamp(MIN_TTL_MS, MAX_TTL_MS);
        self.dynamic_ttl_ms.store(clamped, Ordering::Release);

        tracing::debug!(
            hit_ratio_pct,
            old_ttl_ms = current_ttl,
            new_ttl_ms = clamped,
            "HeatPredictor TTL tuning"
        );

        // 重置统计窗口
        self.evict_hit_count.store(0, Ordering::Release);
        self.evict_miss_count.store(0, Ordering::Release);
    }

    /// 获取淘汰命中率（用于监控/测试）
    pub fn evict_hit_ratio(&self) -> f32 {
        let hits = self.evict_hit_count.load(Ordering::Acquire);
        let misses = self.evict_miss_count.load(Ordering::Acquire);
        let total = hits + misses;
        if total == 0 {
            return 0.0;
        }
        hits as f32 / total as f32
    }
}
