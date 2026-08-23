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
    ref_count: AtomicU32,
    /// TTL 过期时间戳（epoch ms）。到期且 ref==0 时可旋转到冷区。
    expires_at: AtomicU64,
    /// 最后访问时间（epoch ms）
    last_access_ms: AtomicU64,
    /// EWMA 访问频率（定点数：存储 freq * 1000）。
    /// 不是朴素累加 count，而是 α*新 + (1-α)*旧 的衰减平均。
    access_freq_ewma: AtomicU32,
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

// ─── HeatPredictor ────────────────────────────────────────────

/// per-table 学习率预测器
///
/// 维护表级访问统计，动态调整 TTL 窗口：
/// - 高频表 → TTL 延长（热数据保持更久）
/// - 低频表 → TTL 缩短（冷数据尽快旋转）
/// - 基于淘汰命中率反馈调优（淘汰后被再读 = TTL 太短）
pub struct HeatPredictor {
    /// 表级 EWMA 访问频率（定点数 freq * 1000）
    table_freq_ewma: AtomicU32,
    /// 动态 TTL 窗口（毫秒）。基于历史访问模式自适应。
    dynamic_ttl_ms: AtomicU64,
    /// 淘汰后又被读的次数（预测错误：TTL 设太短了）
    evict_hit_count: AtomicU64,
    /// 淘汰后未被读的次数（预测正确）
    evict_miss_count: AtomicU64,
    /// 反馈调优计数器（每 N 次淘汰后调整一次 TTL）
    feedback_counter: AtomicU32,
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

// ─── HotRegionManager ─────────────────────────────────────────

/// 热区管理器（per-backend，替代原 heat_tracker）
///
/// 管理 per-key 的 HotEntryMeta + per-table 的 HeatPredictor。
/// 读路径 acquire/release ref，写路径创建 HotEntry，后台扫描淘汰。
///
/// 审计 AUDIT-2026-08-10-BATCH5-3.2：hot_region 内存元数据崩溃恢复
/// 状态：⚠️ 已确认（设计约束）
/// 原因：hot_region 是内存结构，崩溃后丢失。重建依赖 bitcask 热区数据本身：
///       WAL replay 调 insert_row/update_row/delete_row 时不会重新注册 hot_region，
///       但 bitcask 数据仍在，后续查询通过 ensure_block_hot / promote_block
///       逐步恢复热区元数据。
/// 修复方向：当前设计可接受；如需加速恢复，可在 WAL replay 中增加 hot_region
///       注册回放，但会增加 replay 复杂度。
pub struct HotRegionManager {
    /// per-key 元数据：table\0key → HotEntryMeta
    entries: parking_lot::RwLock<HashMap<String, HotEntryMeta>>,
    /// per-table 学习率预测器
    predictors: parking_lot::RwLock<HashMap<String, HeatPredictor>>,
}

impl Default for HotRegionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl HotRegionManager {
    pub fn new() -> Self {
        Self {
            entries: parking_lot::RwLock::new(HashMap::new()),
            predictors: parking_lot::RwLock::new(HashMap::new()),
        }
    }

    /// 生成 per-key 的存储键
    fn entry_key(table: &str, key: i64) -> String {
        format!("{}\0{}", table, key)
    }

    /// reader 获取引用（ref +1）。如果 key 不在热区则返回 false。
    pub fn acquire(&self, table: &str, key: i64) -> bool {
        let k = Self::entry_key(table, key);
        let entries = self.entries.read();
        if let Some(meta) = entries.get(&k) {
            meta.acquire();
            return true;
        }
        false
    }

    /// reader 释放引用（ref -1）
    pub fn release(&self, table: &str, key: i64) {
        let k = Self::entry_key(table, key);
        let entries = self.entries.read();
        if let Some(meta) = entries.get(&k) {
            meta.release();
        }
    }

    /// 记录一次访问（touch EWMA + 刷新 TTL）
    pub fn touch(&self, table: &str, key: i64) {
        let k = Self::entry_key(table, key);
        let ttl = self.predictor_ttl(table);
        let entries = self.entries.read();
        if let Some(meta) = entries.get(&k) {
            meta.touch(ttl);
        }
        // 表级预测器也 touch
        let predictors = self.predictors.read();
        if let Some(pred) = predictors.get(table) {
            pred.touch();
        }
    }

    /// 新写入或冷→热提升时注册新条目
    pub fn register(&self, table: &str, key: i64) {
        let k = Self::entry_key(table, key);
        let ttl = self.predictor_ttl(table);
        let mut entries = self.entries.write();
        entries.insert(k, HotEntryMeta::with_ttl(ttl));

        // 确保 predictor 存在
        let mut predictors = self.predictors.write();
        predictors.entry(table.to_string()).or_default();
    }

    /// 判断 key 是否可安全淘汰（ref==0 且过期）
    pub fn is_evictable(&self, table: &str, key: i64) -> bool {
        let k = Self::entry_key(table, key);
        let entries = self.entries.read();
        entries.get(&k).map(|m| m.is_evictable()).unwrap_or(true)
    }

    /// 判断 key 是否有活跃 reader（ref > 0）
    pub fn has_readers(&self, table: &str, key: i64) -> bool {
        let k = Self::entry_key(table, key);
        let entries = self.entries.read();
        entries.get(&k).map(|m| m.ref_count() > 0).unwrap_or(false)
    }

    /// 移除一个 key 的元数据（旋转到冷区后调用）
    pub fn remove(&self, table: &str, key: i64) {
        let k = Self::entry_key(table, key);
        self.entries.write().remove(&k);
    }

    /// **TOCTOU 安全删除**：仅当 ref_count == 0 时才移除元数据
    ///
    /// 修复 rotate_hot_to_cold 的 TOCTOU 竞态：
    /// 旧代码先 has_readers(read lock) 检查 ref==0，释放 read lock 后 remove(write lock)。
    /// 在两把锁之间，reader 可以 acquire(+1 ref)，导致 remove 删掉了一个有 reader 的 entry。
    ///
    /// 此方法在 **同一个 write lock** 内检查 ref_count 并删除，消除竞态窗口。
    /// 如果 ref_count > 0（reader 在检查期间 acquire 了），返回 false 不删除。
    ///
    /// 无条目（key 未 register，如 insert_many_binary 批量路径）= 无 reader 保护，
    /// 返回 true 允许删除——此前返回 `is_some()` 把无条目误判为"有活跃 reader"，
    /// 导致 rotate 后 bitcask 已旋转数据永不清理（泄漏 + 每次全量重转）。
    pub fn try_remove_if_no_readers(&self, table: &str, key: i64) -> bool {
        let k = Self::entry_key(table, key);
        let mut entries = self.entries.write();
        if let Some(meta) = entries.get(&k)
            && meta.ref_count() > 0
        {
            return false; // reader 在检查期间 acquire 了，放弃删除
        }
        entries.remove(&k);
        true
    }

    /// 扫描所有可淘汰的 key（后台线程调用）
    ///
    /// 返回 (table, key) 列表，调用方负责执行实际旋转。
    pub fn collect_evictable(&self) -> Vec<(String, i64)> {
        let entries = self.entries.read();
        let mut result = Vec::new();
        for (k, meta) in entries.iter() {
            if meta.is_evictable() {
                // 解析 table\0key
                if let Some(pos) = k.find('\0') {
                    let table = &k[..pos];
                    let key_str = &k[pos + 1..];
                    if let Ok(key) = key_str.parse::<i64>() {
                        result.push((table.to_string(), key));
                    }
                }
            }
        }
        result
    }

    /// 记录淘汰事件（反馈学习率）
    pub fn record_eviction(&self, table: &str, was_reaccessed: bool) {
        let predictors = self.predictors.read();
        if let Some(pred) = predictors.get(table) {
            pred.record_eviction(was_reaccessed);
        }
    }

    /// 表是否被判定为"热"（旋转前检查）
    pub fn is_table_hot(&self, table: &str) -> bool {
        let predictors = self.predictors.read();
        predictors.get(table).map(|p| p.is_hot()).unwrap_or(false)
    }

    /// 获取表的动态 TTL
    fn predictor_ttl(&self, table: &str) -> u64 {
        let predictors = self.predictors.read();
        predictors
            .get(table)
            .map(|p| p.ttl_ms())
            .unwrap_or(DEFAULT_TTL_MS)
    }

    /// 热区条目数（监控/测试用）
    pub fn entry_count(&self) -> usize {
        self.entries.read().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_entry_ref_count_lifecycle() {
        let meta = HotEntryMeta::with_ttl(5000);
        assert_eq!(meta.ref_count(), 0);

        meta.acquire();
        assert_eq!(meta.ref_count(), 1);

        meta.acquire();
        assert_eq!(meta.ref_count(), 2);

        meta.release();
        assert_eq!(meta.ref_count(), 1);

        meta.release();
        assert_eq!(meta.ref_count(), 0);
    }

    #[test]
    fn hot_entry_ref_count_no_underflow() {
        let meta = HotEntryMeta::new();
        meta.release();
        meta.release();
        meta.release();
        assert_eq!(meta.ref_count(), 0, "ref_count 不应下溢");
    }

    #[test]
    fn hot_entry_ewma_decay() {
        let meta = HotEntryMeta::with_ttl(5000);
        // 首次 freq = α = 0.3
        assert!((meta.access_freq() - 0.3).abs() < 0.01);

        // touch 后 freq = α + (1-α)*old = 0.3 + 0.7*0.3 = 0.51
        meta.touch(5000);
        assert!((meta.access_freq() - 0.51).abs() < 0.01);

        // 再 touch：0.3 + 0.7*0.51 = 0.657
        meta.touch(5000);
        assert!((meta.access_freq() - 0.657).abs() < 0.01);
    }

    #[test]
    fn hot_entry_evictable_checks() {
        // 用 expires_at=1（epoch 早期）确保已过期
        let meta = HotEntryMeta::with_ttl(0);
        // 手动设 expires_at 到过去（确保 is_expired 为 true）
        meta.expires_at.store(1, Ordering::Release);

        meta.acquire();
        assert!(!meta.is_evictable(), "有 reader 时不可淘汰");

        meta.release();
        assert!(meta.is_evictable(), "ref==0 且过期 → 可淘汰");
    }

    #[test]
    fn heat_predictor_ttl_adjustment() {
        let pred = HeatPredictor::new();
        let initial_ttl = pred.ttl_ms();

        // 模拟 50 次淘汰，全部 hit（TTL 太短）
        for _ in 0..50 {
            pred.record_eviction(true);
        }

        let adjusted = pred.ttl_ms();
        assert!(
            adjusted > initial_ttl,
            "淘汰命中率高 → TTL 应延长: {} -> {}",
            initial_ttl,
            adjusted
        );
    }

    #[test]
    fn hot_region_manager_acquire_release() {
        let mgr = HotRegionManager::new();

        // 注册一个 key
        mgr.register("users", 42);

        // acquire → release
        assert!(mgr.acquire("users", 42));
        assert!(mgr.has_readers("users", 42));

        mgr.release("users", 42);
        assert!(!mgr.has_readers("users", 42));

        // 未注册的 key
        assert!(!mgr.acquire("orders", 99));
    }

    #[test]
    fn hot_region_manager_collect_evictable() {
        let mgr = HotRegionManager::new();

        // 注册一个 key，expires_at 设到过去（已过期）
        let _k = "evict_me";
        {
            let mut entries = mgr.entries.write();
            let expired = HotEntryMeta::with_ttl(0);
            expired.expires_at.store(1, Ordering::Release); // epoch=1，确保过期
            entries.insert(HotRegionManager::entry_key("t", 1), expired);
            entries.insert(
                HotRegionManager::entry_key("t", 2),
                HotEntryMeta::with_ttl(60_000), // 不会过期
            );
        }

        let evictable = mgr.collect_evictable();
        assert_eq!(evictable.len(), 1, "只有 key=1 可淘汰（key=2 未过期）");
        assert_eq!(evictable[0].0, "t");
        assert_eq!(evictable[0].1, 1);
    }
}
