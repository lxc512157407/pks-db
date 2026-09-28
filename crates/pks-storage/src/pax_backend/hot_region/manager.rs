//! 热区管理器（自 hot_region.rs 1:1 下沉）：HotRegionManager。

//! 热区 热度+TTL 核心机制 + 学习率预测
//!
//! ## 设计目标
//!
//! 替代 MVCC 版本链，用更简单的 热度+TTL 实现冷热自动分离：
//! - `ref_count` 是**访问热度计数**：读/写访问 `heat_up` 加一加热成热点，
//!   TTL 到期经 `cool_down` 减一冷却成冷区（归零）。
//! - TTL 到期 + 热度==0 → 自动旋转到冷区（pax 列存）
//! - 冷→热自动提升（读 miss 冷区 → 拉回热区）
//! - 学习率 EWMA 预测访问频率，自适应调整 TTL
//!
//! ## 核心数据结构
//!
//! - `HotEntryMeta`：per-key 元数据（ref_count=热度 + expires_at + EWMA freq）
//! - `HeatPredictor`：per-table 学习率预测器（动态 TTL + 淘汰统计）

use super::DEFAULT_TTL_MS;
use super::entry::{HotEntryMeta, now_ms};
use super::predictor::HeatPredictor;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

///       注册回放，但会增加 replay 复杂度。
pub struct HotRegionManager {
    /// per-key 元数据：table\0key → HotEntryMeta
    pub(crate) entries: parking_lot::RwLock<HashMap<String, HotEntryMeta>>,
    /// per-table 学习率预测器
    pub(crate) predictors: parking_lot::RwLock<HashMap<String, HeatPredictor>>,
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
    pub(crate) fn entry_key(table: &str, key: i64) -> String {
        format!("{}\0{}", table, key)
    }

    /// 访问加一 → 加热成热点（ref 设为 ≥1）。如果 key 不在热区则返回 false。
    ///
    /// 调用方：读路径 `touch`（已含 `heat_up`）、写路径 `register`（已含 `heat_up`）。
    pub fn heat_up(&self, table: &str, key: i64) -> bool {
        let k = Self::entry_key(table, key);
        let entries = self.entries.read();
        if let Some(meta) = entries.get(&k) {
            meta.heat_up();
            return true;
        }
        false
    }

    /// TTL 到期/衰减 → 冷却成冷区（ref 归零）
    pub fn cool_down(&self, table: &str, key: i64) {
        let k = Self::entry_key(table, key);
        let entries = self.entries.read();
        if let Some(meta) = entries.get(&k) {
            meta.cool_down();
        }
    }

    /// 记录一次访问（touch EWMA + 刷新 TTL + 加热成热点）
    ///
    /// 读路径每访问一个热区 key 都走这里：既刷新 TTL/更新 EWMA，又 `heat_up` 标记热点。
    pub fn touch(&self, table: &str, key: i64) {
        let k = Self::entry_key(table, key);
        let ttl = self.predictor_ttl(table);
        let entries = self.entries.read();
        if let Some(meta) = entries.get(&k) {
            meta.touch(ttl);
            meta.heat_up();
        }
        // 表级预测器也 touch
        let predictors = self.predictors.read();
        if let Some(pred) = predictors.get(table) {
            pred.touch();
        }
    }

    /// 新写入或冷→热提升时注册新条目（并加热成热点）
    ///
    /// upsert 语义：已存在的条目只加热 + 刷新 TTL（不重置既有热度）；
    /// 新条目创建即标记为热点（ref≥1）。
    pub fn register(&self, table: &str, key: i64) {
        let k = Self::entry_key(table, key);
        let ttl = self.predictor_ttl(table);
        let mut entries = self.entries.write();
        match entries.get(&k) {
            Some(meta) => {
                meta.heat_up(); // 写访问 → 加热成热点
                meta.touch(ttl); // 刷新 TTL（活跃数据延长寿命）
            }
            None => {
                let m = HotEntryMeta::with_ttl(ttl);
                m.heat_up(); // 新键初始即为热点
                entries.insert(k, m);
            }
        }

        // 确保 predictor 存在
        let mut predictors = self.predictors.write();
        predictors.entry(table.to_string()).or_default();
    }

    /// 判断 key 是否可安全淘汰（热度==0 且过期）
    pub fn is_evictable(&self, table: &str, key: i64) -> bool {
        let k = Self::entry_key(table, key);
        let entries = self.entries.read();
        entries.get(&k).map(|m| m.is_evictable()).unwrap_or(true)
    }

    /// 判断 key 是否仍是热点（热度 > 0）
    pub fn is_hot(&self, table: &str, key: i64) -> bool {
        let k = Self::entry_key(table, key);
        let entries = self.entries.read();
        entries.get(&k).map(|m| m.is_hot()).unwrap_or(false)
    }

    /// 移除一个 key 的元数据（旋转到冷区后调用）
    pub fn remove(&self, table: &str, key: i64) {
        let k = Self::entry_key(table, key);
        self.entries.write().remove(&k);
    }

    /// **TOCTOU 安全删除**：仅当 热度 == 0（已是冷区）时才移除元数据
    ///
    /// 修复 rotate_hot_to_cold 的 TOCTOU 竞态：
    /// 旧代码先 is_hot(read lock) 检查，释放 read lock 后 remove(write lock)。
    /// 在两把锁之间，访问可以 heat_up(+1)，导致 remove 删掉了一个仍是热点的 entry。
    ///
    /// 此方法在 **同一个 write lock** 内检查热度并删除，消除竞态窗口。
    /// 如果 热度 > 0（条目在检查期间被访问加热了），返回 false 不删除。
    ///
    /// 无条目（key 未 register，如 insert_many_binary 批量路径）= 无热点保护，
    /// 返回 true 允许删除——此前返回 `is_some()` 把无条目误判为"有活跃 reader"，
    /// 导致 rotate 后 bitcask 已旋转数据永不清理（泄漏 + 每次全量重转）。
    pub fn try_remove_if_cooled(&self, table: &str, key: i64) -> bool {
        let k = Self::entry_key(table, key);
        let mut entries = self.entries.write();
        if let Some(meta) = entries.get(&k)
            && meta.ref_count() > 0
        {
            return false; // 仍是热点（访问在检查期间加热了），保留元数据，下轮 rotate 重试
        }
        entries.remove(&k);
        true
    }

    /// 扫描所有可淘汰的 key（后台线程调用）
    ///
    /// 对每个**已过期**条目先 `cool_down`（TTL 减一 → 冷却成冷区），再判定是否可淘汰。
    /// 返回 (table, key) 列表，调用方负责执行实际旋转。
    pub fn collect_evictable(&self) -> Vec<(String, i64)> {
        let entries = self.entries.read();
        let mut result = Vec::new();
        for (k, meta) in entries.iter() {
            // TTL 到期 → 冷却成冷区（ref 归零），使"热点→冷区"自动发生
            if meta.is_expired() {
                meta.cool_down();
            }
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
