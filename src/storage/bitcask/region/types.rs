use crate::storage::learned_index_pla::{
    HireIndex, LippIndex, PiecewiseLinearIndex, SelfDesigningIndex, WaldenIndex,
};
/// Region 类型定义：Zone Map、排序索引、元数据
use std::collections::HashMap;
use std::sync::RwLock;

/// 单个数值字段的 Zone Map
#[derive(Debug, Clone, Default)]
pub struct FieldRange {
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl FieldRange {
    pub fn update(&mut self, value: f64) {
        if self.min.is_none_or(|min| value < min) {
            self.min = Some(value);
        }
        if self.max.is_none_or(|max| value > max) {
            self.max = Some(value);
        }
    }

    /// 判断查询范围 [low, high] 是否可能与本 region 有交集
    pub fn may_match(&self, low: f64, high: f64) -> bool {
        match (self.min, self.max) {
            (Some(rmin), Some(rmax)) => rmin <= high && rmax >= low,
            _ => true,
        }
    }
}

/// 所有字段的 Zone Map 集合
#[derive(Debug, Clone, Default)]
pub struct FieldZoneMap {
    pub fields: HashMap<String, FieldRange>,
}

impl FieldZoneMap {
    pub fn update_from_value(&mut self, field: &str, value: &serde_json::Value) {
        if let Some(n) = value.as_f64() {
            self.fields.entry(field.to_string()).or_default().update(n);
        }
    }

    /// 判断指定字段的范围条件是否可能命中本 region
    pub fn may_match_field(&self, field: &str, low: f64, high: f64) -> bool {
        self.fields
            .get(field)
            .map_or(true, |range| range.may_match(low, high))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionState {
    Open,
    Sealed,
}

#[derive(Debug, Clone, Default)]
pub struct KeyZoneMap {
    pub min_key: Option<Vec<u8>>,
    pub max_key: Option<Vec<u8>>,
}

impl KeyZoneMap {
    pub(crate) fn update(&mut self, key: &[u8]) {
        if self.min_key.as_ref().is_none_or(|min| key < min.as_slice()) {
            self.min_key = Some(key.to_vec());
        }
        if self.max_key.as_ref().is_none_or(|max| key > max.as_slice()) {
            self.max_key = Some(key.to_vec());
        }
    }
}

/// 排序索引：按字段值排序的 (value, record_ptr) 数组
///
/// 增强版（DobLIX VLDB 2025 + LIPP SIGMOD 2021 + WALDEN 2026）：
/// - 小数据集（<1000）：直接二分查找（L0）
/// - 大数据集（>=1000）：PLA 学习索引加速（L1）+ LIPP 精确映射消除 last-mile
/// - 工作负载感知：WALDEN 记录访问频率，热点 key 查找更快
/// - HIRE 混合索引：PLA 预测 + 二分保底（误差过大自动降级）
/// - Self-Designing：自动选择最优索引类型（PLA/LIPP/线性/二分）
#[derive(Debug)]
pub struct SortedFieldIndex {
    pub entries: Vec<(f64, u64)>,
    /// PLA 学习索引（>=1000 条目时自动训练）
    pla_index: Option<PiecewiseLinearIndex>,
    /// LIPP 精确映射（>=1000 条目时自动训练）
    lipp_index: Option<LippIndex>,
    /// WALDEN 工作负载感知索引（查询 1000 次后自动重排序）
    walden_index: Option<WaldenIndex>,
    /// HIRE 混合学习索引（PLA + 二分保底，SIGMOD 2026）
    hire_index: Option<RwLock<HireIndex>>,
    /// Self-Designing 自动索引选择器（SIGMOD 2026, NUS）
    self_designing_index: Option<RwLock<SelfDesigningIndex>>,
    /// 是否已训练学习索引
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

impl Default for SortedFieldIndex {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            pla_index: None,
            lipp_index: None,
            walden_index: None,
            hire_index: None,
            self_designing_index: None,
            learned_trained: false,
        }
    }
}

impl SortedFieldIndex {
    /// 用给定的 entries 创建索引（用于测试）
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

    /// 触发学习索引训练（在封印/compaction 时调用）
    pub fn train_learned_index(&mut self) {
        if self.entries.len() < 1000 {
            return; // 小数据集不值得训练
        }

        let keys: Vec<f64> = self.entries.iter().map(|(v, _)| *v).collect();
        let positions: Vec<u64> = self.entries.iter().map(|(_, p)| *p).collect();

        // Self-Designing: 自动选择最优索引类型
        let mut sdi = SelfDesigningIndex::new();
        sdi.auto_train(&keys, &positions);
        self.self_designing_index = Some(RwLock::new(sdi));

        // 训练 PLA（最大误差 64）
        let mut pla = PiecewiseLinearIndex::new(64);
        pla.train(&keys, &positions);
        self.pla_index = Some(pla);

        // 训练 LIPP
        let mut lipp = LippIndex::new(64);
        lipp.train(&keys, &positions);
        self.lipp_index = Some(lipp);

        // 训练 WALDEN（工作负载感知，初始权重均等）
        let mut walden = WaldenIndex::new(64);
        walden.train(&keys, &positions);
        self.walden_index = Some(walden);

        // 训练 HIRE 混合索引（PLA + 二分保底）
        let mut hire = HireIndex::new(64);
        hire.train(&keys, &positions);
        self.hire_index = Some(RwLock::new(hire));

        self.learned_trained = true;
    }

    /// 范围查找 [low, high)
    ///
    /// 优化路径：
    /// - 有 HIRE 索引：HIRE 混合查询（PLA 预测 + 误差检测 + 二分保底）
    /// - 有学习索引：PLA 预测起点位置 → 局部搜索（减少比较次数）
    /// - 无学习索引：标准二分查找
    pub fn find_range(&self, low: f64, high: f64) -> Vec<u64> {
        if self.entries.is_empty() {
            return vec![];
        }

        // HIRE 混合路径：PLA 预测 + 误差检测 + 二分保底
        if let Some(ref hire) = self.hire_index {
            let keys_vec: Vec<f64> = self.entries.iter().map(|(v, _)| *v).collect();
            let (pred_start, used_learned) = hire.write().unwrap().lookup(low, &keys_vec);
            let (pred_end, _) = hire.write().unwrap().lookup(high, &keys_vec);

            if used_learned {
                // 学习索引命中，在预测位置附近局部搜索
                let search_range = if pred_end > pred_start {
                    pred_end - pred_start
                } else {
                    pred_start - pred_end
                };
                let search_range = search_range.max(64);
                let search_start = if pred_start > search_range / 2 {
                    pred_start - search_range / 2
                } else {
                    0
                };
                let search_end = std::cmp::min(search_start + search_range, self.entries.len());

                if search_start < search_end && search_end - search_start < self.entries.len() / 2 {
                    return self.entries[search_start..search_end]
                        .iter()
                        .filter(|(v, _)| *v >= low && *v < high)
                        .map(|(_, ptr)| *ptr)
                        .collect();
                }
            }
            // HIRE 降级到二分保底，继续走下面的标准路径
        }

        // PLA 加速路径：用学习索引预测起点位置
        if let Some(ref pla) = self.pla_index {
            let (pred_start, err_start) = pla.predict(low);
            let (pred_end, _err_end) = pla.predict(high);

            if err_start > 0 && pred_start > 0 {
                // 在预测位置附近局部搜索（比全量二分查找快）
                let search_start = pred_start.saturating_sub(err_start as u64) as usize;
                let search_end = std::cmp::min(
                    (pred_end + err_start as u64 * 2) as usize,
                    self.entries.len(),
                );

                if search_start < search_end && search_end - search_start < self.entries.len() / 2 {
                    // 局部范围足够小，值得用学习索引加速
                    return self.entries[search_start..search_end]
                        .iter()
                        .filter(|(v, _)| *v >= low && *v < high)
                        .map(|(_, ptr)| *ptr)
                        .collect();
                }
            }
        }

        // 回退：标准二分查找
        let start = self.entries.partition_point(|(v, _)| *v < low);
        let end = self.entries.partition_point(|(v, _)| *v < high);
        self.entries[start..end]
            .iter()
            .map(|(_, ptr)| *ptr)
            .collect()
    }

    /// 精确值查找（LIPP/WALDEN/HIRE 优化路径）
    ///
    /// 返回匹配的 record_ptr 列表
    pub fn find_exact(&mut self, value: f64) -> Vec<u64> {
        // WALDEN 路径（工作负载感知，热点 key 查找更快）
        if let Some(ref mut walden) = self.walden_index {
            let (pos, needs_search) = walden.lookup(value);
            if !needs_search && pos > 0 {
                let idx = pos as usize;
                if idx < self.entries.len() && (self.entries[idx].0 - value).abs() < 1e-10 {
                    // 每 1000 次查询后自动重排序
                    if walden.total_lookups() % 1000 == 0 {
                        walden.reorder_by_workload();
                    }
                    return vec![self.entries[idx].1];
                }
            }
            // WALDEN 未精确命中，回退到 LIPP
        }

        // LIPP 快速路径
        if let Some(ref mut lipp) = self.lipp_index {
            let (pos, needs_last_mile) = lipp.lookup(value);
            if !needs_last_mile && pos > 0 {
                // LIPP 精确命中，直接验证
                let idx = pos as usize;
                if idx < self.entries.len() && (self.entries[idx].0 - value).abs() < 1e-10 {
                    return vec![self.entries[idx].1];
                }
            }
        }

        // HIRE 混合路径：PLA 预测 + 误差检测 + 二分保底
        if let Some(ref hire) = self.hire_index {
            let keys: Vec<f64> = self.entries.iter().map(|(v, _)| *v).collect();
            let (pos, used_learned) = hire.write().unwrap().lookup(value, &keys);
            // 验证 HIRE 预测位置
            if pos < self.entries.len() && (self.entries[pos].0 - value).abs() < 1e-10 {
                return vec![self.entries[pos].1];
            }
            // HIRE 未命中或降级到二分，但尝试相邻位置（保底机制）
            if used_learned {
                let search_start = if pos > 16 { pos - 16 } else { 0 };
                let search_end = std::cmp::min(pos + 16, self.entries.len());
                for entry in &self.entries[search_start..search_end] {
                    if (entry.0 - value).abs() < 1e-10 {
                        return vec![entry.1];
                    }
                }
            }
            // HIRE 保底也失败，继续走标准二分
        }

        // 回退：二分查找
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

#[derive(Debug, Clone)]
pub struct RegionMeta {
    pub id: u16,
    pub state: RegionState,
    pub key_zone: KeyZoneMap,
    pub field_zone: FieldZoneMap,
    pub record_count: u64,
    pub file_size: u64,
    pub sorted_indexes: HashMap<String, SortedFieldIndex>,
}

impl RegionMeta {
    pub(crate) fn new(id: u16, state: RegionState, file_size: u64) -> Self {
        Self {
            id,
            state,
            key_zone: KeyZoneMap::default(),
            field_zone: FieldZoneMap::default(),
            record_count: 0,
            file_size,
            sorted_indexes: HashMap::new(),
        }
    }
}

/// 常量
const _OFFSET_BITS: u64 = 48;
pub const OFFSET_MASK: u64 = (1u64 << 48) - 1;
pub const DEFAULT_MAX_REGION_BYTES: u64 = 64 * 1024 * 1024;
