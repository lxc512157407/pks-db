//! 热区管理域（hot_region.rs 目录化 1:1 下沉）。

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

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// EWMA 衰减系数（定点数：300 = 0.300）
/// α=0.3：近期访问权重 30%，历史衰减 70%
pub(crate) const EWMA_ALPHA_MILLI: u32 = 300;

/// 默认 TTL（毫秒）。首次访问或学习率未收敛时使用。
pub(crate) const DEFAULT_TTL_MS: u64 = 10_000;

/// TTL 调优边界
pub(crate) const MIN_TTL_MS: u64 = 2_000;

pub(crate) const MAX_TTL_MS: u64 = 300_000;

/// 淘汰命中率反馈窗口：超过此比例说明 TTL 太短
pub(crate) const EVICT_HIT_RATIO_TOO_HIGH: u32 = 30;

/// 淘汰命中率反馈窗口：低于此比例说明 TTL 太长
pub(crate) const EVICT_HIT_RATIO_TOO_LOW: u32 = 5;

/// TTL 调整因子
pub(crate) const TTL_GROW_FACTOR: u64 = 3;

pub(crate) const TTL_SHRINK_FACTOR: u64 = 2;

pub(crate) const TTL_GROW_DIVISOR: u64 = 2;

pub(crate) const TTL_SHRINK_DIVISOR: u64 = 3;

mod entry;
mod manager;
mod predictor;

pub use entry::*;
pub use manager::*;
pub use predictor::*;

#[cfg(test)]
mod tests;
