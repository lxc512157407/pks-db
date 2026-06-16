use std::sync::RwLock;

use crate::storage::learned_index_pla::{
    HireIndex, LippIndex, PiecewiseLinearIndex, SelfDesigningIndex, WaldenIndex,
};

/// 排序索引：按字段值排序的 (value, record_ptr) 数组
///
/// 增强版（DobLIX VLDB 2025 + LIPP SIGMOD 2021 + WALDEN 2026）：
/// - 小数据集（<1000）：直接二分查找（L0）
/// - 大数据集（>=1000）：PLA 学习索引加速（L1）+ LIPP 精确映射消除 last-mile
/// - 工作负载感知：WALDEN 记录访问频率，热点 key 查找更快
/// - HIRE 混合索引：PLA 预测 + 二分保底（误差过大自动降级）
/// - Self-Designing：自动选择最优索引类型（PLA/LIPP/线性/二分）
#[derive(Debug, Default)]
pub struct SortedFieldIndex {
    pub entries: Vec<(f64, u64)>,
    pla_index: Option<PiecewiseLinearIndex>,
    lipp_index: Option<LippIndex>,
    walden_index: Option<WaldenIndex>,
    hire_index: Option<RwLock<HireIndex>>,
    self_designing_index: Option<RwLock<SelfDesigningIndex>>,
    learned_trained: bool,
}

impl Clone for SortedFieldIndex {
    fn clone(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            pla_index: self.pla_index.clone(),
            lipp_index: self.lipp_index.clone(),
            walden_index: self.walden_index.clone(),
            hire_index: self
                .hire_index
                .as_ref()
                .map(|h| RwLock::new(h.read().unwrap().clone())),
            self_designing_index: self
                .self_designing_index
                .as_ref()
                .map(|s| RwLock::new(s.read().unwrap().clone())),
            learned_trained: self.learned_trained,
        }
    }
}

impl SortedFieldIndex {
    /// 用给定的 entries 创建索引
    pub fn from_entries(entries: Vec<(f64, u64)>) -> Self {
        Self {
            entries,
            pla_index: None,
            lipp_index: None,
            walden_index: None,
            hire_index: None,
            self_designing_index: None,
            learned_trained: false,
        }
    }

    /// 触发学习索引训练
    pub fn train_learned_index(&mut self) {
        if self.entries.len() < 1000 {
            return;
        }
        let keys: Vec<f64> = self.entries.iter().map(|(v, _)| *v).collect();
        let positions: Vec<u64> = self.entries.iter().map(|(_, p)| *p).collect();
        let mut sdi = SelfDesigningIndex::new();
        sdi.auto_train(&keys, &positions);
        self.self_designing_index = Some(RwLock::new(sdi));
        let mut pla = PiecewiseLinearIndex::new(64);
        pla.train(&keys, &positions);
        self.pla_index = Some(pla);
        let mut lipp = LippIndex::new(64);
        lipp.train(&keys, &positions);
        self.lipp_index = Some(lipp);
        let mut walden = WaldenIndex::new(64);
        walden.train(&keys, &positions);
        self.walden_index = Some(walden);
        let mut hire = HireIndex::new(64);
        hire.train(&keys, &positions);
        self.hire_index = Some(RwLock::new(hire));
        self.learned_trained = true;
    }

    /// 范围查找 [low, high)
    pub fn find_range(&self, low: f64, high: f64) -> Vec<u64> {
        if self.entries.is_empty() {
            return vec![];
        }
        if let Some(ref hire) = self.hire_index {
            let keys_vec: Vec<f64> = self.entries.iter().map(|(v, _)| *v).collect();
            let hire = hire.read().unwrap();
            let (pred_start, used_learned) = hire.lookup_readonly(low, &keys_vec);
            let (pred_end, _) = hire.lookup_readonly(high, &keys_vec);
            if used_learned {
                let search_range = pred_end.abs_diff(pred_start);
                let search_range = search_range.max(64);
                let search_start = pred_start.saturating_sub(search_range / 2);
                let search_end = std::cmp::min(search_start + search_range, self.entries.len());
                if search_start < search_end && search_end - search_start < self.entries.len() / 2 {
                    return self.entries[search_start..search_end]
                        .iter()
                        .filter(|(v, _)| *v >= low && *v < high)
                        .map(|(_, ptr)| *ptr)
                        .collect();
                }
            }
        }
        if let Some(ref pla) = self.pla_index {
            let (pred_start, err_start) = pla.predict(low);
            let (pred_end, _err_end) = pla.predict(high);
            if err_start > 0 && pred_start > 0 {
                let search_start = pred_start.saturating_sub(err_start as u64) as usize;
                let search_end = std::cmp::min(
                    (pred_end + err_start as u64 * 2) as usize,
                    self.entries.len(),
                );
                if search_start < search_end && search_end - search_start < self.entries.len() / 2 {
                    return self.entries[search_start..search_end]
                        .iter()
                        .filter(|(v, _)| *v >= low && *v < high)
                        .map(|(_, ptr)| *ptr)
                        .collect();
                }
            }
        }
        let start = self.entries.partition_point(|(v, _)| *v < low);
        let end = self.entries.partition_point(|(v, _)| *v < high);
        self.entries[start..end]
            .iter()
            .map(|(_, ptr)| *ptr)
            .collect()
    }

    /// 精确值查找
    pub fn find_exact(&mut self, value: f64) -> Vec<u64> {
        if let Some(ref mut walden) = self.walden_index {
            let (pos, needs_search) = walden.lookup(value);
            if !needs_search && pos > 0 {
                let idx = pos as usize;
                if idx < self.entries.len() && (self.entries[idx].0 - value).abs() < 1e-10 {
                    if walden.total_lookups() % 1000 == 0 {
                        walden.reorder_by_workload();
                    }
                    return vec![self.entries[idx].1];
                }
            }
        }
        if let Some(ref mut lipp) = self.lipp_index {
            let (pos, needs_last_mile) = lipp.lookup(value);
            if !needs_last_mile && pos > 0 {
                let idx = pos as usize;
                if idx < self.entries.len() && (self.entries[idx].0 - value).abs() < 1e-10 {
                    return vec![self.entries[idx].1];
                }
            }
        }
        if let Some(ref hire) = self.hire_index {
            let keys: Vec<f64> = self.entries.iter().map(|(v, _)| *v).collect();
            let (pos, used_learned) = hire.write().unwrap().lookup(value, &keys);
            if pos < self.entries.len() && (self.entries[pos].0 - value).abs() < 1e-10 {
                return vec![self.entries[pos].1];
            }
            if used_learned {
                let search_start = pos.saturating_sub(16);
                let search_end = std::cmp::min(pos + 16, self.entries.len());
                for entry in &self.entries[search_start..search_end] {
                    if (entry.0 - value).abs() < 1e-10 {
                        return vec![entry.1];
                    }
                }
            }
        }
        let idx = self.entries.partition_point(|(v, _)| *v < value);
        let mut result = Vec::new();
        let mut i = idx;
        while i < self.entries.len() && (self.entries[i].0 - value).abs() < 1e-10 {
            result.push(self.entries[i].1);
            i += 1;
        }
        result
    }
}
