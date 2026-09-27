//! 热区条目元数据（自 hot_region.rs 1:1 下沉）：HotEntryMeta + now_ms。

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


// ─── 常量 ──────────────────────────────────────────────────────

/// EWMA 衰减系数（定点数：300 = 0.300）
/// α=0.3：近期访问权重 30%，历史衰减 70%
const EWMA_ALPHA_MILLI: u32 = 300;

/// 默认 TTL（毫秒）。首次访问或学习率未收敛时使用。
const DEFAULT_TTL_MS: u64 = 10_000;

/// TTL 调优边界
const MIN_TTL_MS: u64 = 2_000;
const MAX_TTL_MS: u64 = 300_000;

/// 淘汰命中率反馈窗口：超过此比例说明 TTL 太短
const EVICT_HIT_RATIO_TOO_HIGH: u32 = 30; // 30%
/// 淘汰命中率反馈窗口：低于此比例说明 TTL 太长
const EVICT_HIT_RATIO_TOO_LOW: u32 = 5; // 5%

/// TTL 调整因子
const TTL_GROW_FACTOR: u64 = 3; // *1.5
const TTL_SHRINK_FACTOR: u64 = 2; // /1.5
const TTL_GROW_DIVISOR: u64 = 2;
const TTL_SHRINK_DIVISOR: u64 = 3;

// ─── 辅助函数 ──────────────────────────────────────────────────

/// 获取当前 epoch 毫秒
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ─── HotEntryMeta ─────────────────────────────────────────────

/// 热区条目元数据（per-key）
///
/// 存储在 PaxBackend 的热区管理表中，与 bitcask 的实际数据平行。
/// bitcask value 本身不修改（保持 append-only 语义），元数据在 PaxBackend 侧维护。
///
/// **线程安全**：所有字段都是 Atomic，可并发更新无需加锁。
pub struct HotEntryMeta {
    /// 引用计数：reader 持有时 +1，释放时 -1。>0 时不可淘汰。
    pub(crate) ref_count: AtomicU32,
    /// TTL 过期时间戳（epoch ms）。到期且 ref==0 时可旋转到冷区。
    pub(crate) expires_at: AtomicU64,
    /// 最后访问时间（epoch ms）
    pub(crate) last_access_ms: AtomicU64,
    /// EWMA 访问频率（定点数：存储 freq * 1000）。
    /// 不是朴素累加 count，而是 α*新 + (1-α)*旧 的衰减平均。
    pub(crate) access_freq_ewma: AtomicU32,
}

impl Default for HotEntryMeta {
    fn default() -> Self {
        Self::new()
    }
}

impl HotEntryMeta {
    /// 创建新条目（ref=0, TTL=默认）
    pub fn new() -> Self {
        let now = now_ms();
        Self {
            ref_count: AtomicU32::new(0),
            expires_at: AtomicU64::new(now + DEFAULT_TTL_MS),
            last_access_ms: AtomicU64::new(now),
            access_freq_ewma: AtomicU32::new(0),
        }
    }

    /// 创建新条目并指定 TTL（ref=0，无活跃 reader）
    pub fn with_ttl(ttl_ms: u64) -> Self {
        let now = now_ms();
        Self {
            ref_count: AtomicU32::new(0),
            expires_at: AtomicU64::new(now + ttl_ms),
            last_access_ms: AtomicU64::new(now),
            access_freq_ewma: AtomicU32::new(EWMA_ALPHA_MILLI), // 首次访问 freq=α
        }
    }

    /// reader 获取引用（ref_count +1）
    pub fn acquire(&self) {
        self.ref_count.fetch_add(1, Ordering::AcqRel);
    }

    /// reader 释放引用（ref_count -1）
    pub fn release(&self) {
        // saturating_sub 语义：不会下溢到 u32::MAX
        let _ = self
            .ref_count
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                Some(v.saturating_sub(1))
            });
    }

    /// 当前引用计数
    pub fn ref_count(&self) -> u32 {
        self.ref_count.load(Ordering::Acquire)
    }

    /// 记录一次访问：更新 EWMA 频率 + 刷新 TTL + 更新 last_access
    ///
    /// EWMA 公式：new_freq = α * 1000 + (1-α) * old_freq
    /// 定点运算：freq_milli = ALPHA_MILLI + (1000-ALPHA_MILLI) * old / 1000
    pub fn touch(&self, ttl_ms: u64) {
        let now = now_ms();
        self.last_access_ms.store(now, Ordering::Release);

        // EWMA 衰减更新
        let old_freq = self.access_freq_ewma.load(Ordering::Acquire);
        let new_freq = EWMA_ALPHA_MILLI + ((1000 - EWMA_ALPHA_MILLI) * old_freq) / 1000;
        self.access_freq_ewma.store(new_freq, Ordering::Release);

        // 刷新 TTL（活跃数据延长寿命）
        self.expires_at.store(now + ttl_ms, Ordering::Release);
    }

    /// 是否已过期（now > expires_at）
    pub fn is_expired(&self) -> bool {
        now_ms() > self.expires_at.load(Ordering::Acquire)
    }

    /// 是否可安全淘汰：ref==0 且已过期
    pub fn is_evictable(&self) -> bool {
        self.ref_count() == 0 && self.is_expired()
    }

    /// 获取 EWMA 访问频率（浮点值）
    pub fn access_freq(&self) -> f32 {
        self.access_freq_ewma.load(Ordering::Acquire) as f32 / 1000.0
    }

    /// 最后访问时间
    pub fn last_access_ms(&self) -> u64 {
        self.last_access_ms.load(Ordering::Acquire)
    }
}
