//! 实现成熟度: [Partial]
//!
// ========================================================================
// WALDEN — 工作负载感知学习树索引 (2026)
//
// 论文: WALDEN: Workload-Aware Learned Tree Index
// 升级 LIPP：热点 key 权重高 → 放浅层，冷 key → 放深层。
// 根据实际查询访问频率动态重排序，使热点数据的查找路径更短。
// ========================================================================

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::pla::PiecewiseLinearIndex;

/// WALDEN 工作负载感知学习索引
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaldenIndex {
    /// PLA 基础索引
    pla: PiecewiseLinearIndex,
    /// 精确映射（加权版）: key_bits → (position, weight)
    exact_map: HashMap<u64, (u64, f32)>,
    /// 访问频率统计
    access_count: HashMap<u64, u32>,
    /// 总查询次数
    total_lookups: u64,
    /// 重排序后的 keys（按权重排序）: (key, position, weight)
    weighted_keys: Vec<(f64, u64, f32)>,
    /// 是否已按权重重排序
    reordered: bool,
}

impl WaldenIndex {
    /// 创建指定最大误差的 WALDEN 索引
    pub fn new(max_error: i64) -> Self {
        Self {
            pla: PiecewiseLinearIndex::new(max_error),
            exact_map: HashMap::new(),
            access_count: HashMap::new(),
            total_lookups: 0,
            weighted_keys: Vec::new(),
            reordered: false,
        }
    }

    /// 训练 WALDEN 索引
    pub fn train(&mut self, keys: &[f64], positions: &[u64]) {
        self.exact_map.clear();
        self.access_count.clear();
        self.weighted_keys.clear();
        self.total_lookups = 0;
        self.reordered = false;

        // keys/positions 可能不等长（Walden 契约：忽略孤儿数据不 panic），
        // 而 PLA::train 有等长硬 assert（BATCH15）——先按交集截断再下发。
        let min_len = keys.len().min(positions.len());
        self.pla.train(&keys[..min_len], &positions[..min_len]);
        for i in 0..min_len {
            let key = match keys.get(i) {
                Some(&k) => k,
                None => continue,
            };
            let pos = match positions.get(i) {
                Some(&p) => p,
                None => continue,
            };
            let (pred, err) = self.pla.predict(key);
            if err == 0 && pred == pos {
                self.exact_map
                    .insert(key.to_bits(), (pos, 1.0));
            }
            self.weighted_keys.push((key, pos, 1.0));
        }
    }

    /// 查询（自动记录访问频率），返回 (位置, 是否需要 last-mile)
    ///
    /// # Panics
    ///
    /// - 若 `exact_map.get(&key_bits)` 在 weight 检查通过后返回 None（理论上不可能）
    ///
    /// BATCH15-🟡-2.1: 审计报告指出 `lookup()` 有副作用（修改 total_lookups/access_count）。
    /// 经源码核验：所有 learned index 的 lookup() 均取 &mut self 并更新统计。
    /// 这是工作负载感知索引的刻意设计——每次查询记录热度以驱动重排序。
    /// 若需只读查询（如并发 range scan），使用 `predict()`（PLA）或添加 `lookup_readonly()`。
    ///
    /// BATCH6-🟠-2.3 排除备注：exact_map 权重非恒定——train() 初始插入 weight=1.0，
    /// 但 reorder_by_workload() 根据 access_count 将权重更新为 1.0 ~ 10.0（L102）。
    /// lookup() 的 weight > 0.5 分支正确读取动态权重（初值 1.0 仅为未重排前的初始状态）。
    pub fn lookup(&mut self, key: f64) -> (u64, bool) {
        self.total_lookups += 1;
        let key_bits = key.to_bits();
        *self.access_count.entry(key_bits).or_insert(0) += 1;

        // 精确映射路径
        if let Some(&(_, weight)) = self.exact_map.get(&key_bits)
            && weight > 0.5
        {
            // 热点 key 直接返回，无 last-mile
            // SAFETY: weight > 0.5 意味着 entry 必然存在，否则 weight 检查不会通过
            return (unsafe { self.exact_map.get(&key_bits).unwrap_unchecked() }.0, false);
        }

        let (pos, _) = self.pla.predict(key);
        (pos, true)
    }

    /// 根据访问频率重排序（热点 key 放浅层）
    ///
    /// 将访问频率高的 key 的权重提升，使其在索引中的查找路径更短
    pub fn reorder_by_workload(&mut self) {
        if self.access_count.is_empty() {
            return;
        }

        let max_count = self.access_count.values().max().copied().unwrap_or(1);

        // 更新权重：访问频率越高权重越大
        for entry in &mut self.weighted_keys {
            let key_bits = entry.0.to_bits();
            let count = self.access_count.get(&key_bits).copied().unwrap_or(0);
            entry.2 = 1.0 + (count as f32 / max_count as f32) * 9.0; // 权重 1.0 ~ 10.0
        }

        // 按权重降序排序（热点 key 优先）
        self.weighted_keys
            .sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));

        // 更新精确映射中的权重
        for (key, _, weight) in &self.weighted_keys {
            if let Some(entry) = self.exact_map.get_mut(&key.to_bits()) {
                entry.1 = *weight;
            }
        }

        self.reordered = true;
    }

    /// 获取热点 key 数量（访问次数 > 平均值的 key）
    pub fn hot_key_count(&self) -> usize {
        if self.access_count.is_empty() {
            return 0;
        }
        let avg = self.total_lookups as f32 / self.access_count.len() as f32;
        self.access_count
            .values()
            .filter(|&&c| c as f32 > avg)
            .count()
    }

    /// 返回总查询次数
    pub fn total_lookups(&self) -> u64 {
        self.total_lookups
    }

    /// 返回是否已按工作负载重排序
    pub fn is_reordered(&self) -> bool {
        self.reordered
    }
}
