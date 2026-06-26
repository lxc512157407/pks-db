/// Filter Optimizer 鈥?鍥涚骇鑷€傚簲杩囨护绠＄嚎
///
/// 璁捐鍒涙剰锛?///   1. 鍥涚骇鐎戝竷寮忚繃婊?(Cascade Filtering)锛?///      L1 Aeris(鑼冨洿棰勬祴) 鈫?L2 ZoneMap(min/max) 鈫?L3 Bloom(绛夊€? 鈫?L4 Scalar(绮剧‘)
///      姣忎竴绾ч兘鍙兘璺宠繃澶ч噺涓嶆弧瓒虫潯浠剁殑鍧楋紝瓒婃棭鍓灊瓒婂ソ
///   2. 鑷€傚簲绛栫暐閫夋嫨 (Adaptive Strategy)锛?///      鍒嗘瀽鏌ヨ鏉′欢绫诲瀷锛岃嚜鍔ㄩ€夋嫨鏈€浼樿繃婊ょ骇缁勫悎
///      - 绾寖鍥存煡璇?鈫?Aeris + ZoneMap
///      - 绾瓑鍊兼煡璇?鈫?Bloom + ZoneMap
///      - 娣峰悎鏌ヨ 鈫?鍥涚骇鍏ㄥ紑
///   3. 閫夋嫨鎬т及璁?(Selectivity Estimation)锛?///      鍩轰簬鍘嗗彶鏌ヨ缁熻浼拌姣忔潯鏉′欢鐨勯€夋嫨鎬?///      閫夋嫨鎬т綆鐨勬潯浠朵紭鍏堟墽琛岋紙灏芥棭鍓灊锛?///   4. 杩囨护缁熻鍙嶉 (Filter Stats Feedback)锛?///      璁板綍姣忕骇杩囨护鐨勯€氳繃鐜囷紝鐢ㄤ簬鑷€傚簲璋冩暣绛栫暐
///
/// 涓庣幇鏈夋ā鍧楃殑鍏崇郴锛?///   - aeris_filter.rs: AerisFilter 鑼冨洿棰勬祴
///   - bloom.rs: FieldBloomFilters 绛夊€艰繃婊?///   - columnar_store.rs: ZoneMap 鍒楃骇缁熻
///   - pax_backend.rs: PaxBlock 鍧楃骇鎵弿
///
/// DSQP 闆嗘垚:
///   {"operation": "select", "table": "users", "filters": {"users": {"age": {"$gt": 25}, "name": "Alice"}}}
///   鈫?FilterOptimizer 鑷姩閫夋嫨 Aeris(age>25) 鈫?ZoneMap(age) 鈫?Bloom(name=Alice) 绠＄嚎

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::aeris_filter::AerisFilter;
use super::bloom::FieldBloomFilters;
use super::columnar_store::{ColumnValue, ZoneMap};

// ========================================================================
// 杩囨护鏉′欢 (Filter Conditions)
// ========================================================================

/// 鍗曚釜杩囨护鏉′欢
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FilterCondition {
    /// 绛夊€兼煡璇? field = value
    Eq { field: String, value: ColumnValue },
    /// 鑼冨洿鏌ヨ: field > low
    Gt { field: String, value: ColumnValue },
    /// 鑼冨洿鏌ヨ: field >= low
    Gte { field: String, value: ColumnValue },
    /// 鑼冨洿鏌ヨ: field < high
    Lt { field: String, value: ColumnValue },
    /// 鑼冨洿鏌ヨ: field <= high
    Lte { field: String, value: ColumnValue },
    /// 鑼冨洿鏌ヨ: field BETWEEN low AND high
    Between { field: String, low: ColumnValue, high: ColumnValue },
    /// 瀛楃涓插寘鍚? field LIKE '%pattern%'
    Contains { field: String, pattern: String },
}

impl FilterCondition {
    /// 鑾峰彇瀛楁鍚?    pub fn field(&self) -> &str {
        match self {
            FilterCondition::Eq { field, .. } => field,
            FilterCondition::Gt { field, .. } => field,
            FilterCondition::Gte { field, .. } => field,
            FilterCondition::Lt { field, .. } => field,
            FilterCondition::Lte { field, .. } => field,
            FilterCondition::Between { field, .. } => field,
            FilterCondition::Contains { field, .. } => field,
        }
    }

    /// 鏄惁涓鸿寖鍥存潯浠?    pub fn is_range(&self) -> bool {
        matches!(
            self,
            FilterCondition::Gt { .. }
                | FilterCondition::Gte { .. }
                | FilterCondition::Lt { .. }
                | FilterCondition::Lte { .. }
                | FilterCondition::Between { .. }
        )
    }

    /// 鏄惁涓虹瓑鍊兼潯浠?    pub fn is_equality(&self) -> bool {
        matches!(self, FilterCondition::Eq { .. })
    }

    /// 鎻愬彇鏁板€艰寖鍥达紙鐢ㄤ簬 Aeris/ZoneMap锛?    pub fn numeric_range(&self) -> Option<(i64, i64)> {
        match self {
            FilterCondition::Gt { value, .. } => value.as_i64().map(|v| (v + 1, i64::MAX)),
            FilterCondition::Gte { value, .. } => value.as_i64().map(|v| (v, i64::MAX)),
            FilterCondition::Lt { value, .. } => value.as_i64().map(|v| (i64::MIN, v - 1)),
            FilterCondition::Lte { value, .. } => value.as_i64().map(|v| (i64::MIN, v)),
            FilterCondition::Between { low, high, .. } => {
                let lo = low.as_i64().or_else(|| low.as_f64().map(|f| f as i64))?;
                let hi = high.as_i64().or_else(|| high.as_f64().map(|f| f as i64))?;
                Some((lo, hi))
            }
            _ => None,
        }
    }

    /// 鎻愬彇绛夊€硷紙鐢ㄤ簬 Bloom Filter锛?    pub fn equality_value(&self) -> Option<&ColumnValue> {
        match self {
            FilterCondition::Eq { value, .. } => Some(value),
            _ => None,
        }
    }

    /// 鎻愬彇瀛楃涓茬瓑鍊?    pub fn equality_str(&self) -> Option<&str> {
        match self {
            FilterCondition::Eq { value, .. } => value.as_str(),
            _ => None,
        }
    }
}

/// 杩囨护鏉′欢缁勶紙AND 璇箟锛?#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FilterGroup {
    pub conditions: Vec<FilterCondition>,
}

impl FilterGroup {
    pub fn new() -> Self {
        FilterGroup { conditions: Vec::new() }
    }

    pub fn eq(field: impl Into<String>, value: ColumnValue) -> Self {
        FilterGroup {
            conditions: vec![FilterCondition::Eq { field: field.into(), value }],
        }
    }

    pub fn and(mut self, cond: FilterCondition) -> Self {
        self.conditions.push(cond);
        self
    }

    /// 鎸夊瓧娈靛垎缁勬潯浠?    pub fn group_by_field(&self) -> HashMap<&str, Vec<&FilterCondition>> {
        let mut groups: HashMap<&str, Vec<&FilterCondition>> = HashMap::new();
        for cond in &self.conditions {
            groups.entry(cond.field()).or_default().push(cond);
        }
        groups
    }
}

// ========================================================================
// 鍧楄繃婊や笂涓嬫枃 (Block Filter Context)
// ========================================================================

/// 姣忎釜鍧楃骇鍒殑杩囨护鍏冩暟鎹?#[derive(Debug, Clone)]
pub struct BlockFilterMeta {
    /// 鍧楃储寮?    pub block_idx: usize,
    /// 姣忓垪鐨?ZoneMap
    pub zone_maps: HashMap<String, ZoneMap>,
    /// Bloom Filter 闆嗗悎
    pub bloom: Option<FieldBloomFilters>,
}

/// 琛ㄧ骇鍒殑杩囨护涓婁笅鏂?pub struct TableFilterContext {
    /// Aeris Filter锛堢敤浜庤寖鍥撮娴嬶紝鎸夊瓧娈碉級
    pub aeris_filters: HashMap<String, AerisFilter>,
    /// 鍧楃骇鍏冩暟鎹?    pub block_metas: Vec<BlockFilterMeta>,
    /// 鎬诲潡鏁?    pub num_blocks: usize,
}

impl TableFilterContext {
    pub fn new(num_blocks: usize) -> Self {
        TableFilterContext {
            aeris_filters: HashMap::new(),
            block_metas: (0..num_blocks)
                .map(|i| BlockFilterMeta {
                    block_idx: i,
                    zone_maps: HashMap::new(),
                    bloom: None,
                })
                .collect(),
            num_blocks,
        }
    }

    /// 璁剧疆 Aeris Filter锛堟寜瀛楁锛?    pub fn set_aeris(&mut self, field: impl Into<String>, filter: AerisFilter) {
        self.aeris_filters.insert(field.into(), filter);
    }

    /// 璁剧疆鍧?ZoneMap
    pub fn set_block_zone_map(&mut self, block_idx: usize, field: impl Into<String>, zm: ZoneMap) {
        if block_idx < self.block_metas.len() {
            self.block_metas[block_idx].zone_maps.insert(field.into(), zm);
        }
    }

    /// 璁剧疆鍧?Bloom Filter
    pub fn set_block_bloom(&mut self, block_idx: usize, bloom: FieldBloomFilters) {
        if block_idx < self.block_metas.len() {
            self.block_metas[block_idx].bloom = Some(bloom);
        }
    }
}

// ========================================================================
// 杩囨护缁熻 (Filter Statistics)
// ========================================================================

/// 杩囨护缁熻 鈥?璁板綍姣忕骇鐨勫壀鏋濇晥鐜?#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FilterStats {
    /// 鎬诲潡鏁?    pub total_blocks: usize,
    /// Aeris 杩囨护鍚庡墿浣欏潡鏁?    pub after_aeris: usize,
    /// ZoneMap 杩囨护鍚庡墿浣欏潡鏁?    pub after_zone_map: usize,
    /// Bloom 杩囨护鍚庡墿浣欏潡鏁?    pub after_bloom: usize,
    /// 鏈€缁堝€欓€夊潡鏁?    pub final_candidates: usize,
    /// 姣忕骇杩囨护鑰楁椂 (渭s)
    pub aeris_time_us: u64,
    pub zone_map_time_us: u64,
    pub bloom_time_us: u64,
    /// 宸插鐞嗙殑鏌ヨ娆℃暟
    pub queries_processed: u64,
}

impl FilterStats {
    /// 鎬讳綋鍓灊鐜?    pub fn pruning_rate(&self) -> f64 {
        if self.total_blocks == 0 {
            return 0.0;
        }
        1.0 - self.final_candidates as f64 / self.total_blocks as f64
    }

    /// Aeris 鍓灊璐＄尞
    pub fn aeris_contribution(&self) -> f64 {
        if self.total_blocks == 0 {
            return 0.0;
        }
        (self.total_blocks - self.after_aeris) as f64 / self.total_blocks as f64
    }
}

// ========================================================================
// 鑷€傚簲绛栫暐閫夋嫨 (Adaptive Strategy Selection)
// ========================================================================

/// 杩囨护绛栫暐
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum FilterStrategy {
    /// 鍥涚骇鍏ㄥ紑: Aeris 鈫?ZoneMap 鈫?Bloom 鈫?Scalar
    FullCascade,
    /// 鑼冨洿浼樺厛: Aeris 鈫?ZoneMap锛堟棤绛夊€兼潯浠舵椂锛?    RangeOnly,
    /// 绛夊€间紭鍏? Bloom 鈫?ZoneMap锛堟棤鑼冨洿鏉′欢鏃讹級
    EqualityOnly,
    /// 浠?ZoneMap锛堟潯浠跺皯涓旀暟鎹噺灏忔椂锛?    ZoneMapOnly,
    /// 鍏ㄦ壂鎻忥紙鏃犲彲鐢ㄧ储寮曟椂锛?    FullScan,
}

/// 鏍规嵁鏉′欢缁勮嚜鍔ㄩ€夋嫨鏈€浼樼瓥鐣?pub fn select_strategy(conditions: &FilterGroup, ctx: &TableFilterContext) -> FilterStrategy {
    if conditions.conditions.is_empty() {
        return FilterStrategy::FullScan;
    }

    let has_aeris = conditions.conditions.iter().any(|c| {
        c.is_range() && ctx.aeris_filters.contains_key(c.field())
    });
    let has_bloom = conditions.conditions.iter().any(|c| {
        c.is_equality() && ctx.block_metas.first().and_then(|m| m.bloom.as_ref())
            .map(|b| b.has_field(c.field())).unwrap_or(false)
    });
    let has_zone_map = conditions.conditions.iter().any(|c| {
        ctx.block_metas.first().map(|m| m.zone_maps.contains_key(c.field())).unwrap_or(false)
    });

    match (has_aeris, has_bloom, has_zone_map) {
        (true, true, _) => FilterStrategy::FullCascade,
        (true, false, _) => FilterStrategy::RangeOnly,
        (false, true, _) => FilterStrategy::EqualityOnly,
        (false, false, true) => FilterStrategy::ZoneMapOnly,
        _ => FilterStrategy::FullScan,
    }
}

// ========================================================================
// 閫夋嫨鎬т及璁?(Selectivity Estimation)
// ========================================================================

/// 浼拌鏉′欢鐨勯€夋嫨鎬э紙0.0 = 鏃犲尮閰? 1.0 = 鍏ㄥ尮閰嶏級
///
/// 鍩轰簬绠€鍗曞惎鍙戝紡锛?///   - 鑼冨洿鏉′欢: 鍋囪鍧囧寑鍒嗗竷锛屼及绠?(high-low) / (max-min)
///   - 绛夊€兼潯浠? 1 / distinct_count锛堝鏋滅煡閬擄級鎴栭粯璁?0.1
///   - Contains: 榛樿 0.3
pub fn estimate_selectivity(cond: &FilterCondition, zone_map: Option<&ZoneMap>) -> f64 {
    match cond {
        FilterCondition::Eq { .. } => {
            // 绛夊€奸€夋嫨鎬?鈮?1 / distinct_count
            if let Some(zm) = zone_map {
                if zm.distinct_count > 0 {
                    1.0 / zm.distinct_count as f64
                } else {
                    0.1
                }
            } else {
                0.1
            }
        }
        FilterCondition::Between { low, high, .. } => {
            if let (Some(zm), Some(lo), Some(hi)) = (zone_map, low.as_f64(), high.as_f64()) {
                let (min, max) = (zm.min.as_f64().unwrap_or(0.0), zm.max.as_f64().unwrap_or(1.0));
                let range = max - min;
                if range > 0.0 {
                    ((hi - lo) / range).clamp(0.01, 1.0)
                } else {
                    1.0
                }
            } else {
                0.3
            }
        }
        FilterCondition::Gt { .. } | FilterCondition::Gte { .. } => 0.4,
        FilterCondition::Lt { .. } | FilterCondition::Lte { .. } => 0.4,
        FilterCondition::Contains { .. } => 0.3,
    }
}

/// 鎸夐€夋嫨鎬ф帓搴忔潯浠讹紙浣庨€夋嫨鎬т紭鍏堬紝灏芥棭鍓灊锛?pub fn order_by_selectivity(conditions: &[FilterCondition], ctx: &TableFilterContext) -> Vec<usize> {
    let mut indexed: Vec<(usize, f64)> = conditions
        .iter()
        .enumerate()
        .map(|(i, cond)| {
            let zm = ctx.block_metas.first()
                .and_then(|m| m.zone_maps.get(cond.field()));
            (i, estimate_selectivity(cond, zm))
        })
        .collect();
    indexed.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    indexed.into_iter().map(|(i, _)| i).collect()
}

// ========================================================================
// Filter Optimizer 鈥?鏍稿績杩囨护绠＄嚎
// ========================================================================

/// 杩囨护浼樺寲鍣?鈥?鍥涚骇鐎戝竷寮忚繃婊?///
/// 绠＄嚎锛?///   鍏ㄩ儴鍧?鈫?[L1 Aeris] 鈫?[L2 ZoneMap] 鈫?[L3 Bloom] 鈫?鍊欓€夊潡
///
/// 姣忕骇杈撳叆鏄笂涓€绾х殑杈撳嚭锛岃秺杩囨护鍧楄秺灏戙€?/// 鑷€傚簲绛栫暐锛氭牴鎹潯浠剁被鍨嬭烦杩囦笉閫傜敤鐨勭骇鍒€?pub struct FilterOptimizer {
    /// 杩囨护缁熻
    stats: FilterStats,
    /// 宸插鐞嗘煡璇㈡鏁帮紙鐢ㄤ簬鑷€傚簲璋冩暣锛?    query_count: u64,
}

impl FilterOptimizer {
    pub fn new() -> Self {
        FilterOptimizer {
            stats: FilterStats::default(),
            query_count: 0,
        }
    }

    /// 鎵ц杩囨护绠＄嚎
    ///
    /// 杈撳叆: 鏉′欢缁?+ 琛ㄨ繃婊や笂涓嬫枃
    /// 杈撳嚭: 鍊欓€夊潡绱㈠紩鍒楄〃 + 缁熻
    pub fn filter(
        &mut self,
        conditions: &FilterGroup,
        ctx: &TableFilterContext,
    ) -> (Vec<usize>, FilterStats) {
        let total = ctx.num_blocks;
        if total == 0 || conditions.conditions.is_empty() {
            let stats = FilterStats {
                total_blocks: total,
                final_candidates: total,
                ..Default::default()
            };
            return ((0..total).collect(), stats);
        }

        let strategy = select_strategy(conditions, ctx);

        // 鍒濆鍊欓€?= 鍏ㄩ儴鍧?        let mut candidates: Vec<usize> = (0..total).collect();
        let mut stats = FilterStats {
            total_blocks: total,
            ..Default::default()
        };

        // 鎸夐€夋嫨鎬ф帓搴忔潯浠?        let ordered = order_by_selectivity(&conditions.conditions, ctx);

        // 鈹€鈹€ L1: Aeris Filter锛堣寖鍥撮娴嬶級鈹€鈹€
        if matches!(strategy, FilterStrategy::FullCascade | FilterStrategy::RangeOnly) {
            let start = std::time::Instant::now();

            candidates.retain(|&block_idx| {
                self.pass_aeris(block_idx, &ordered, conditions, ctx)
            });

            stats.aeris_time_us = start.elapsed().as_micros() as u64;
            stats.after_aeris = candidates.len();
        } else {
            stats.after_aeris = candidates.len();
        }

        // 鈹€鈹€ L2: ZoneMap锛坢in/max 鍓灊锛夆攢鈹€
        if matches!(strategy, FilterStrategy::FullCascade | FilterStrategy::RangeOnly | FilterStrategy::EqualityOnly | FilterStrategy::ZoneMapOnly) {
            let start = std::time::Instant::now();

            candidates.retain(|&block_idx| {
                self.pass_zone_map(block_idx, &ordered, conditions, ctx)
            });

            stats.zone_map_time_us = start.elapsed().as_micros() as u64;
            stats.after_zone_map = candidates.len();
        } else {
            stats.after_zone_map = candidates.len();
        }

        // 鈹€鈹€ L3: Bloom Filter锛堢瓑鍊奸鍒わ級鈹€鈹€
        if matches!(strategy, FilterStrategy::FullCascade | FilterStrategy::EqualityOnly) {
            let start = std::time::Instant::now();

            candidates.retain(|&block_idx| {
                self.pass_bloom(block_idx, &ordered, conditions, ctx)
            });

            stats.bloom_time_us = start.elapsed().as_micros() as u64;
            stats.after_bloom = candidates.len();
        } else {
            stats.after_bloom = candidates.len();
        }

        stats.final_candidates = candidates.len();
        stats.queries_processed = self.query_count + 1;

        // 鏇存柊绱缁熻
        self.query_count += 1;
        self.stats = stats.clone();

        (candidates, stats)
    }

    /// L1: Aeris 杩囨护 鈥?鑼冨洿鏉′欢棰勬祴鍊欓€夊潡
    fn pass_aeris(
        &self,
        block_idx: usize,
        ordered: &[usize],
        conditions: &FilterGroup,
        ctx: &TableFilterContext,
    ) -> bool {
        for &cond_idx in ordered {
            let cond = &conditions.conditions[cond_idx];
            if !cond.is_range() {
                continue;
            }

            if let Some(range) = cond.numeric_range() {
                let field = cond.field();
                if let Some(aeris) = ctx.aeris_filters.get(field) {
                    let predicted = aeris.query_range(range.0, range.1);
                    if !predicted.contains(&block_idx) {
                        return false; // Aeris 鎺掗櫎
                    }
                }
            }
        }
        true
    }

    /// L2: ZoneMap 杩囨护 鈥?妫€鏌ュ潡鐨?min/max 鏄惁婊¤冻鏉′欢
    fn pass_zone_map(
        &self,
        block_idx: usize,
        _ordered: &[usize],
        conditions: &FilterGroup,
        ctx: &TableFilterContext,
    ) -> bool {
        let meta = &ctx.block_metas[block_idx];

        for cond in &conditions.conditions {
            let field = cond.field();
            if let Some(zm) = meta.zone_maps.get(field) {
                if !self.check_zone_map(cond, zm) {
                    return false;
                }
            }
        }
        true
    }

    /// 妫€鏌ュ崟涓?ZoneMap 鏄惁婊¤冻鏉′欢
    fn check_zone_map(&self, cond: &FilterCondition, zm: &ZoneMap) -> bool {
        match cond {
            FilterCondition::Eq { value, .. } => zm.may_contain(value),
            FilterCondition::Gt { value, .. } => {
                if let (Some(v), Some(max)) = (value.as_f64(), zm.max.as_f64()) {
                    max > v
                } else {
                    true
                }
            }
            FilterCondition::Gte { value, .. } => {
                if let (Some(v), Some(max)) = (value.as_f64(), zm.max.as_f64()) {
                    max >= v
                } else {
                    true
                }
            }
            FilterCondition::Lt { value, .. } => {
                if let (Some(v), Some(min)) = (value.as_f64(), zm.min.as_f64()) {
                    min < v
                } else {
                    true
                }
            }
            FilterCondition::Lte { value, .. } => {
                if let (Some(v), Some(min)) = (value.as_f64(), zm.min.as_f64()) {
                    min <= v
                } else {
                    true
                }
            }
            FilterCondition::Between { low, high, .. } => zm.overlaps_range(low, high),
            _ => true, // Contains 鏉′欢鏃犳硶鐢?ZoneMap 鍒ゆ柇
        }
    }

    /// L3: Bloom Filter 杩囨护 鈥?绛夊€兼潯浠堕鍒?    fn pass_bloom(
        &self,
        block_idx: usize,
        _ordered: &[usize],
        conditions: &FilterGroup,
        ctx: &TableFilterContext,
    ) -> bool {
        let meta = &ctx.block_metas[block_idx];
        let bloom = match &meta.bloom {
            Some(b) => b,
            None => return true, // 鏃?Bloom 鈫?鏀捐
        };

        for cond in &conditions.conditions {
            if let Some(value_str) = cond.equality_str() {
                let field = cond.field();
                if bloom.has_field(field) && !bloom.might_contain(field, value_str) {
                    return false; // Bloom 鎺掗櫎
                }
            }
        }
        true
    }

    /// 鑾峰彇绱缁熻
    pub fn stats(&self) -> &FilterStats {
        &self.stats
    }

    /// 閲嶇疆缁熻
    pub fn reset_stats(&mut self) {
        self.stats = FilterStats::default();
        self.query_count = 0;
    }
}

impl Default for FilterOptimizer {
    fn default() -> Self {
        Self::new()
    }
}

// ========================================================================
// 鍧楃骇鍒爣閲忚繃婊?(Block Scalar Filter)
// ========================================================================

/// 鍦ㄥ潡鍐呴儴閫愯杩囨护锛圠4 绮剧‘杩囨护锛?///
/// 妫€鏌?ColumnValue 鏄惁婊¤冻 FilterCondition
pub fn evaluate_condition(value: &ColumnValue, cond: &FilterCondition) -> bool {
    match cond {
        FilterCondition::Eq { value: target, .. } => value == target,
        FilterCondition::Gt { value: target, .. } => {
            match (value.as_f64(), target.as_f64()) {
                (Some(v), Some(t)) => v > t,
                _ => false,
            }
        }
        FilterCondition::Gte { value: target, .. } => {
            match (value.as_f64(), target.as_f64()) {
                (Some(v), Some(t)) => v >= t,
                _ => false,
            }
        }
        FilterCondition::Lt { value: target, .. } => {
            match (value.as_f64(), target.as_f64()) {
                (Some(v), Some(t)) => v < t,
                _ => false,
            }
        }
        FilterCondition::Lte { value: target, .. } => {
            match (value.as_f64(), target.as_f64()) {
                (Some(v), Some(t)) => v <= t,
                _ => false,
            }
        }
        FilterCondition::Between { low, high, .. } => {
            match (value.as_f64(), low.as_f64(), high.as_f64()) {
                (Some(v), Some(lo), Some(hi)) => v >= lo && v <= hi,
                _ => false,
            }
        }
        FilterCondition::Contains { pattern, .. } => {
            match value.as_str() {
                Some(s) => s.contains(pattern.as_str()),
                None => false,
            }
        }
    }
}

/// 鎵归噺杩囨护琛?鈥?杩斿洖婊¤冻鎵€鏈夋潯浠剁殑琛岀储寮?pub fn filter_rows(
    rows: &[HashMap<String, ColumnValue>],
    conditions: &FilterGroup,
) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| {
            conditions.conditions.iter().all(|cond| {
                row.get(cond.field())
                    .map(|v| evaluate_condition(v, cond))
                    .unwrap_or(false)
            })
        })
        .map(|(i, _)| i)
        .collect()
}

// ========================================================================
// 娴嬭瘯
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_ctx() -> TableFilterContext {
        let mut ctx = TableFilterContext::new(10);

        // Aeris Filter: age 鍒?[0, 100], [100, 200], ..., [900, 1000]
        let mins: Vec<i64> = (0..10).map(|i| i as i64 * 100).collect();
        let maxs: Vec<i64> = (0..10).map(|i| i as i64 * 100 + 99).collect();
        ctx.set_aeris("age", AerisFilter::build(mins, maxs));

        // ZoneMap + Bloom per block
        for i in 0..10 {
            ctx.set_block_zone_map(i, "age", ZoneMap {
                min: ColumnValue::Int64(i as i64 * 100),
                max: ColumnValue::Int64(i as i64 * 100 + 99),
                null_count: 0,
                distinct_count: 100,
            });

            let mut bloom = FieldBloomFilters::new();
            bloom.insert("status", "active", 100);
            bloom.insert("status", "inactive", 100);
            bloom.insert("name", &format!("user_{}", i), 100);
            ctx.set_block_bloom(i, bloom);
        }

        ctx
    }

    #[test]
    fn test_filter_condition_types() {
        let eq = FilterCondition::Eq { field: "name".into(), value: ColumnValue::String("alice".into()) };
        assert!(eq.is_equality());
        assert!(!eq.is_range());
        assert_eq!(eq.field(), "name");

        let gt = FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(25) };
        assert!(gt.is_range());
        assert!(!gt.is_equality());
        assert_eq!(gt.numeric_range(), Some((26, i64::MAX)));
    }

    #[test]
    fn test_filter_group() {
        let group = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(25) })
            .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) });

        assert_eq!(group.conditions.len(), 2);

        let groups = group.group_by_field();
        assert_eq!(groups.len(), 2);
        assert!(groups.contains_key("age"));
        assert!(groups.contains_key("status"));
    }

    #[test]
    fn test_strategy_selection() {
        let ctx = make_test_ctx();

        // 鑼冨洿鏌ヨ 鈫?RangeOnly 鎴?FullCascade
        let range_group = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(250) });
        let strategy = select_strategy(&range_group, &ctx);
        assert!(matches!(strategy, FilterStrategy::RangeOnly | FilterStrategy::FullCascade));

        // 绛夊€兼煡璇?鈫?EqualityOnly 鎴?FullCascade
        let eq_group = FilterGroup::new()
            .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) });
        let strategy = select_strategy(&eq_group, &ctx);
        assert!(matches!(strategy, FilterStrategy::EqualityOnly | FilterStrategy::FullCascade));

        // 绌烘潯浠?鈫?FullScan
        let empty = FilterGroup::new();
        assert_eq!(select_strategy(&empty, &ctx), FilterStrategy::FullScan);
    }

    #[test]
    fn test_selectivity_estimation() {
        let eq = FilterCondition::Eq { field: "name".into(), value: ColumnValue::String("alice".into()) };
        let sel = estimate_selectivity(&eq, None);
        assert!(sel > 0.0 && sel <= 1.0);

        let zm = ZoneMap {
            min: ColumnValue::Int64(0),
            max: ColumnValue::Int64(1000),
            null_count: 0,
            distinct_count: 500,
        };
        let sel_with_zm = estimate_selectivity(&eq, Some(&zm));
        assert!(sel_with_zm > 0.0 && sel_with_zm < 0.1);

        let between = FilterCondition::Between {
            field: "age".into(),
            low: ColumnValue::Int64(200),
            high: ColumnValue::Int64(400),
        };
        let sel_range = estimate_selectivity(&between, Some(&zm));
        assert!(sel_range > 0.0 && sel_range < 1.0);
    }

    #[test]
    fn test_order_by_selectivity() {
        let ctx = make_test_ctx();
        let group = FilterGroup::new()
            .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) })
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(50) });

        let order = order_by_selectivity(&group.conditions, &ctx);
        assert_eq!(order.len(), 2);
    }

    #[test]
    fn test_filter_optimizer_range_query() {
        let ctx = make_test_ctx();
        let mut optimizer = FilterOptimizer::new();

        // 鏌ヨ age > 250 鈫?搴旇鍙繑鍥?block 3+
        let group = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(250) });

        let (candidates, stats) = optimizer.filter(&group, &ctx);

        // 鍓灊鍚庡潡鏁板簲 < 鎬诲潡鏁?        assert!(candidates.len() < 10, "should prune some blocks, got {} candidates", candidates.len());
        assert!(stats.total_blocks == 10);
        assert!(stats.pruning_rate() > 0.0, "should have some pruning");

        // block 0 (age 0-99) 鍜?block 1 (100-199) 鍜?block 2 (200-299) 搴旇琚帓闄?        assert!(!candidates.contains(&0));
        assert!(!candidates.contains(&1));
    }

    #[test]
    fn test_filter_optimizer_equality_query() {
        let ctx = make_test_ctx();
        let mut optimizer = FilterOptimizer::new();

        // 鏌ヨ status = "active" 鈫?Bloom 鏃犳硶鎺掗櫎锛坅ctive 鍦ㄦ墍鏈夊潡涓級
        let group = FilterGroup::new()
            .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) });

        let (candidates, stats) = optimizer.filter(&group, &ctx);
        // Bloom 鍖呭惈 "active" 鈫?涓嶆帓闄?        assert!(candidates.len() > 0);

        // 鏌ヨ status = "nonexistent" 鈫?Bloom 搴旀帓闄ゆ墍鏈夊潡
        let group2 = FilterGroup::new()
            .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("nonexistent".into()) });

        let (candidates2, _) = optimizer.filter(&group2, &ctx);
        assert!(candidates2.is_empty(), "Bloom should exclude all blocks for nonexistent value");
    }

    #[test]
    fn test_filter_optimizer_combined_query() {
        let ctx = make_test_ctx();
        let mut optimizer = FilterOptimizer::new();

        // 娣峰悎鏌ヨ: age > 200 AND status = "active"
        let group = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(200) })
            .and(FilterCondition::Eq { field: "status".into(), value: ColumnValue::String("active".into()) });

        let (candidates, stats) = optimizer.filter(&group, &ctx);

        // 搴旇琚寖鍥存潯浠跺壀鏋?        assert!(candidates.len() < 10);
        assert!(stats.after_aeris <= 10);
    }

    #[test]
    fn test_filter_optimizer_empty_conditions() {
        let ctx = make_test_ctx();
        let mut optimizer = FilterOptimizer::new();

        let group = FilterGroup::new();
        let (candidates, _) = optimizer.filter(&group, &ctx);
        assert_eq!(candidates.len(), 10); // 鏃犳潯浠?鈫?鍏ㄩ儴鍧?    }

    #[test]
    fn test_filter_optimizer_stats() {
        let ctx = make_test_ctx();
        let mut optimizer = FilterOptimizer::new();

        let group = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(500) });

        let (_, stats) = optimizer.filter(&group, &ctx);

        assert_eq!(stats.total_blocks, 10);
        assert!(stats.final_candidates < 10);
        assert!(stats.pruning_rate() > 0.0);
        assert_eq!(stats.queries_processed, 1);
    }

    #[test]
    fn test_evaluate_condition() {
        let val = ColumnValue::Int64(42);

        assert!(evaluate_condition(&val, &FilterCondition::Eq { field: "x".into(), value: ColumnValue::Int64(42) }));
        assert!(!evaluate_condition(&val, &FilterCondition::Eq { field: "x".into(), value: ColumnValue::Int64(43) }));
        assert!(evaluate_condition(&val, &FilterCondition::Gt { field: "x".into(), value: ColumnValue::Int64(40) }));
        assert!(!evaluate_condition(&val, &FilterCondition::Gt { field: "x".into(), value: ColumnValue::Int64(42) }));
        assert!(evaluate_condition(&val, &FilterCondition::Lt { field: "x".into(), value: ColumnValue::Int64(50) }));
        assert!(evaluate_condition(&val, &FilterCondition::Between { field: "x".into(), low: ColumnValue::Int64(40), high: ColumnValue::Int64(50) }));

        let str_val = ColumnValue::String("hello world".into());
        assert!(evaluate_condition(&str_val, &FilterCondition::Contains { field: "x".into(), pattern: "world".into() }));
        assert!(!evaluate_condition(&str_val, &FilterCondition::Contains { field: "x".into(), pattern: "xyz".into() }));
    }

    #[test]
    fn test_filter_rows() {
        let rows = vec![
            HashMap::from([
                ("name".into(), ColumnValue::String("Alice".into())),
                ("age".into(), ColumnValue::Int64(25)),
            ]),
            HashMap::from([
                ("name".into(), ColumnValue::String("Bob".into())),
                ("age".into(), ColumnValue::Int64(30)),
            ]),
            HashMap::from([
                ("name".into(), ColumnValue::String("Charlie".into())),
                ("age".into(), ColumnValue::Int64(35)),
            ]),
        ];

        let conditions = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(28) });

        let result = filter_rows(&rows, &conditions);
        assert_eq!(result, vec![1, 2]);

        let conditions2 = FilterGroup::new()
            .and(FilterCondition::Eq { field: "name".into(), value: ColumnValue::String("Alice".into()) });

        let result2 = filter_rows(&rows, &conditions2);
        assert_eq!(result2, vec![0]);
    }

    #[test]
    fn test_filter_stats_pruning_rate() {
        let stats = FilterStats {
            total_blocks: 100,
            after_aeris: 60,
            after_zone_map: 30,
            after_bloom: 15,
            final_candidates: 15,
            ..Default::default()
        };
        assert!((stats.pruning_rate() - 0.85).abs() < 0.01);
        assert!((stats.aeris_contribution() - 0.4).abs() < 0.01);
    }

    #[test]
    fn test_between_numeric_range() {
        let cond = FilterCondition::Between {
            field: "age".into(),
            low: ColumnValue::Int64(20),
            high: ColumnValue::Int64(40),
        };
        assert_eq!(cond.numeric_range(), Some((20, 40)));
    }

    #[test]
    fn test_optimizer_reset_stats() {
        let mut optimizer = FilterOptimizer::new();
        let ctx = make_test_ctx();

        let group = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(500) });
        optimizer.filter(&group, &ctx);
        assert!(optimizer.stats().queries_processed > 0);

        optimizer.reset_stats();
        assert_eq!(optimizer.stats().queries_processed, 0);
    }

    #[test]
    fn test_optimizer_multiple_queries() {
        let ctx = make_test_ctx();
        let mut optimizer = FilterOptimizer::new();

        // 鏌ヨ 1: age > 800 鈫?搴斿彧鍓╂渶鍚庡嚑涓潡
        let g1 = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(800) });
        let (c1, _) = optimizer.filter(&g1, &ctx);
        assert!(c1.len() <= 3, "age>800 should have very few candidates");

        // 鏌ヨ 2: age > 0 鈫?鍑犱箮涓嶅壀鏋?        let g2 = FilterGroup::new()
            .and(FilterCondition::Gt { field: "age".into(), value: ColumnValue::Int64(0) });
        let (c2, _) = optimizer.filter(&g2, &ctx);
        assert!(c2.len() >= 9, "age>0 should have most blocks");

        assert_eq!(optimizer.stats().queries_processed, 2);
    }
}
