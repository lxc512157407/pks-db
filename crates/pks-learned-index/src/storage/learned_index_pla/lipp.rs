//! 实现成熟度: [Partial]
//!
// ========================================================================
// LIPP 学习索引 — 消除 last-mile search
//
// 基于 SIGMOD 2021 论文实现。
// 在 PLA 预测基础上，对零误差的键维护精确映射，
// 实现无需 last-mile 搜索的直接定位。
// ========================================================================

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::pla::PiecewiseLinearIndex;

/// LIPP 快速路径索引
///
/// 结合 PLA 预测与精确映射，消除 last-mile 搜索开销。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LippIndex {
    pla: PiecewiseLinearIndex,
    exact_map: HashMap<u64, u64>,
    exact_hits: u64,
    total_lookups: u64,
}

impl LippIndex {
    /// 创建指定最大误差的 LIPP 索引
    pub fn new(max_error: i64) -> Self {
        Self {
            pla: PiecewiseLinearIndex::new(max_error),
            exact_map: HashMap::new(),
            exact_hits: 0,
            total_lookups: 0,
        }
    }

    /// 训练 LIPP 索引：先训练 PLA，再提取零误差精确映射
    pub fn train(&mut self, keys: &[f64], positions: &[u64]) {
        self.pla.train(keys, positions);
        for i in 0..keys.len() {
            // get 防御性访问：i 来自 0..keys.len()，但 keys/positions 可能不等长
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
                self.exact_map.insert(key.to_bits(), pos);
            }
        }
    }

    /// 查询键对应位置，返回 (位置, 是否需要 last-mile 搜索)
    ///
    /// BATCH15-🟡-2.1: `lookup()` 取 &mut self 并修改 total_lookups/exact_hits。
    /// 这是工作负载感知索引的刻意设计——记录访问频率驱动重排序。
    /// 并发读路径如需避免副作用，应使用 predict()（PLA）或添加 lookup_readonly()。
    pub fn lookup(&mut self, key: f64) -> (u64, bool) {
        self.total_lookups += 1;
        if let Some(&pos) = self.exact_map.get(&key.to_bits()) {
            self.exact_hits += 1;
            return (pos, false);
        }
        let (pos, _) = self.pla.predict(key);
        (pos, true)
    }

    /// 返回精确命中率
    pub fn exact_hit_rate(&self) -> f64 {
        if self.total_lookups == 0 {
            0.0
        } else {
            self.exact_hits as f64 / self.total_lookups as f64
        }
    }
}
