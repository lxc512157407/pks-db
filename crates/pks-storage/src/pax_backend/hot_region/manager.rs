//! 热区管理器（自 hot_region.rs 1:1 下沉）：HotRegionManager。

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
use super::entry::{HotEntryMeta, now_ms};
use super::predictor::HeatPredictor;
use super::{DEFAULT_TTL_MS};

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
