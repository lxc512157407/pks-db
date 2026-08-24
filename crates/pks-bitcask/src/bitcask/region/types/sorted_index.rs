#[cfg(feature = "learned-index")]
use std::sync::RwLock;

#[cfg(feature = "learned-index")]
use pks_learned_index::learned_index_pla::{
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
///
/// **learned-index feature 关闭时**：5 个学习索引字段消失，所有查找回退纯二分。
#[derive(Debug, Default)]
pub struct SortedFieldIndex {
    pub entries: Vec<(f64, u64)>,
    #[cfg(feature = "learned-index")]
    pla_index: Option<PiecewiseLinearIndex>,
    #[cfg(feature = "learned-index")]
    lipp_index: Option<LippIndex>,
    #[cfg(feature = "learned-index")]
    walden_index: Option<WaldenIndex>,
    #[cfg(feature = "learned-index")]
    hire_index: Option<RwLock<HireIndex>>,
    #[cfg(feature = "learned-index")]
    self_designing_index: Option<RwLock<SelfDesigningIndex>>,
    #[cfg(feature = "learned-index")]
    learned_trained: bool,
}

impl Clone for SortedFieldIndex {
    fn clone(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            #[cfg(feature = "learned-index")]
            pla_index: self.pla_index.clone(),
            #[cfg(feature = "learned-index")]
            lipp_index: self.lipp_index.clone(),
            #[cfg(feature = "learned-index")]
            walden_index: self.walden_index.clone(),
            #[cfg(feature = "learned-index")]
            hire_index: self
                .hire_index
                .as_ref()
                .and_then(|h| h.read().ok().map(|guard| RwLock::new(guard.clone()))),
            #[cfg(feature = "learned-index")]
            self_designing_index: self
                .self_designing_index
                .as_ref()
                .and_then(|s| s.read().ok().map(|guard| RwLock::new(guard.clone()))),
            #[cfg(feature = "learned-index")]
            learned_trained: self.learned_trained,
        }
    }
}

impl SortedFieldIndex {
    /// 用给定的 entries 创建索引
    pub fn from_entries(entries: Vec<(f64, u64)>) -> Self {
        Self {
            entries,
            #[cfg(feature = "learned-index")]
            pla_index: None,
            #[cfg(feature = "learned-index")]
            lipp_index: None,
            #[cfg(feature = "learned-index")]
            walden_index: None,
            #[cfg(feature = "learned-index")]
            hire_index: None,
            #[cfg(feature = "learned-index")]
            self_designing_index: None,
            #[cfg(feature = "learned-index")]
            learned_trained: false,
        }
    }

    /// 触发学习索引训练
    #[cfg(feature = "learned-index")]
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

    /// noop（learned-index 关闭时）
    #[cfg(not(feature = "learned-index"))]
    pub fn train_learned_index(&mut self) {}

    /// 范围查找 [low, high)
    pub fn find_range(&self, low: f64, high: f64) -> Vec<u64> {
        if self.entries.is_empty() {
            return vec![];
        }
        // learned-index 加速路径
        #[cfg(feature = "learned-index")]
        {
            if let Some(ref hire) = self.hire_index {
                let keys_vec: Vec<f64> = self.entries.iter().map(|(v, _)| *v).collect();
                if let Ok(hire) = hire.read() {
                    let (pred_start, used_learned) = hire.lookup_readonly(low, &keys_vec);
                    let (pred_end, _) = hire.lookup_readonly(high, &keys_vec);
                    if used_learned {
                        let search_range = pred_end.abs_diff(pred_start);
                        let search_range = search_range.max(64);
                        let search_start = pred_start.saturating_sub(search_range / 2);
                        let search_end =
                            std::cmp::min(search_start + search_range, self.entries.len());
                        if search_start < search_end
                            && search_end - search_start < self.entries.len() / 2
                        {
                            return self.entries[search_start..search_end]
                                .iter()
                                .filter(|(v, _)| *v >= low && *v < high)
                                .map(|(_, ptr)| *ptr)
                                .collect();
                        }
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
                    if search_start < search_end
                        && search_end - search_start < self.entries.len() / 2
                    {
                        return self.entries[search_start..search_end]
                            .iter()
                            .filter(|(v, _)| *v >= low && *v < high)
                            .map(|(_, ptr)| *ptr)
                            .collect();
                    }
                }
            }
        }
        // 二分回退（始终可用）
        let start = self.entries.partition_point(|(v, _)| *v < low);
        let end = self.entries.partition_point(|(v, _)| *v < high);
        // 防御：low > high 时 start > end，切片会 panic。
        // 半开区间 [low, high) 在 low >= high 时为空集，安全返回空。
        if start >= end {
            return vec![];
        }
        self.entries[start..end]
            .iter()
            .map(|(_, ptr)| *ptr)
            .collect()
    }

    /// 精确值查找
    ///
    /// 编排逻辑（满足铁律 3）：按 walden → lipp → hire → 二分回退 顺序查询，
    /// 每个学习索引的查找委托给 `find_via_*`，命中即返回；全未命中走二分。
    pub fn find_exact(&mut self, value: f64) -> Vec<u64> {
        // 学习索引优先（按已启用顺序），任一命中即返回。
        #[cfg(feature = "learned-index")]
        {
            if let Some(hit) = self.find_via_walden(value) {
                return hit;
            }
            if let Some(hit) = self.find_via_lipp(value) {
                return hit;
            }
            if let Some(hit) = self.find_via_hire(value) {
                return hit;
            }
        }
        // 回退：二分定位起始位置，线性收集所有相等项。
        let idx = self.entries.partition_point(|(v, _)| *v < value);
        collect_equal_from(&self.entries, idx, value)
    }

    /// 通过 walden 学习索引查找。命中返回 `Some(ptrs)`，未启用/未命中返回 None。
    #[cfg(feature = "learned-index")]
    fn find_via_walden(&mut self, value: f64) -> Option<Vec<u64>> {
        let walden = self.walden_index.as_mut()?;
        let (pos, needs_search) = walden.lookup(value);
        if needs_search || pos == 0 {
            return None;
        }
        let idx = pos as usize;
        // 命中：周期性按工作负载重排，返回单条 ptr。
        if idx < self.entries.len() && float_matches(self.entries[idx].0, value) {
            if walden.total_lookups() % 1000 == 0 {
                walden.reorder_by_workload();
            }
            return Some(vec![self.entries[idx].1]);
        }
        None
    }

    /// 通过 lipp 学习索引查找。命中返回 `Some(ptrs)`，未启用/未命中返回 None。
    #[cfg(feature = "learned-index")]
    fn find_via_lipp(&mut self, value: f64) -> Option<Vec<u64>> {
        let lipp = self.lipp_index.as_mut()?;
        let (pos, needs_last_mile) = lipp.lookup(value);
        if needs_last_mile || pos == 0 {
            return None;
        }
        let idx = pos as usize;
        if idx < self.entries.len() && float_matches(self.entries[idx].0, value) {
            return Some(vec![self.entries[idx].1]);
        }
        None
    }

    /// 通过 hire 学习索引查找（含 ±16 邻域回退搜索）。
    #[cfg(feature = "learned-index")]
    fn find_via_hire(&mut self, value: f64) -> Option<Vec<u64>> {
        let hire = self.hire_index.as_ref()?;
        let keys: Vec<f64> = self.entries.iter().map(|(v, _)| *v).collect();
        let (pos, used_learned) = hire.write().ok()?.lookup(value, &keys);
        // 精确命中。
        if pos < self.entries.len() && float_matches(self.entries[pos].0, value) {
            return Some(vec![self.entries[pos].1]);
        }
        // 学习索引近似命中：在 ±16 邻域内扫描。
        if used_learned {
            let search_start = pos.saturating_sub(16);
            let search_end = std::cmp::min(pos + 16, self.entries.len());
            for entry in &self.entries[search_start..search_end] {
                if float_matches(entry.0, value) {
                    return Some(vec![entry.1]);
                }
            }
        }
        None
    }
}

/// 从 `entries[start_idx..]` 起连续收集所有与 `value` 相等（容差 1e-10）的 ptr。
fn collect_equal_from(entries: &[(f64, u64)], start_idx: usize, value: f64) -> Vec<u64> {
    let mut result = Vec::new();
    let mut i = start_idx;
    while i < entries.len() && float_matches(entries[i].0, value) {
        result.push(entries[i].1);
        i += 1;
    }
    result
}

fn float_matches(left: f64, right: f64) -> bool {
    if left.is_nan() || right.is_nan() {
        return false;
    }
    left == right || (left - right).abs() < 1e-10
}
