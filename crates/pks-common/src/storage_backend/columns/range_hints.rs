use super::*;
/// 后端无关的已封印 Region 元数据（供 filter_optimizer 做区域级裁剪）。
///
/// 由具体后端（如 BitcaskBackend）从自身 RegionManager 转换而来。
/// `field_min`/`field_max` 为该字段在该 Region 内的数值 min/max（None = 无统计）。
#[derive(Debug, Clone, Default)]
pub struct SealedRegionMeta {
    /// Region ID
    pub region_id: u32,
    /// 字段 → (min, max) ZoneMap
    pub field_ranges: std::collections::HashMap<String, (Option<f64>, Option<f64>)>,
}

/// 剪枝提示的区间端点（plan30）。
///
/// 数值族（I64/U64/F64/Date/Timestamp/Decimal）为数值序；字符串为 UTF-8 字典序
/// （`YYYY-MM-DD` 等定长格式字典序 = 时间序，可安全剪枝）。端点 None = 该侧无界。
#[derive(Debug, Clone, PartialEq)]
pub enum RangeBound {
    /// 含端点（>= low / <= high）
    Inclusive(NumericOrStr),
    /// 不含端点（> low / < high）
    Exclusive(NumericOrStr),
}

/// `RangeBound` 承载的单值：数值族或字符串（字典序）。
#[derive(Debug, Clone, PartialEq)]
pub enum NumericOrStr {
    I64(i64),
    U64(u64),
    F64(f64),
    /// Decimal 裸 i128 unscaled + scale（跨 scale 由剪枝侧 rescale 归一，禁走 f64）
    Decimal128(i128, u8),
    Str(String),
}

/// 块级剪枝提示（plan30）：列 → 值域区间。
///
/// 语义：块内该列的值域与区间**求交，交空可安全跳块**；实现拿不准（类型不匹配/
/// zone map 缺失/更新后未重算）必须放行整块——**允许保守多扫，漏扫才是错**。
/// 过滤权威始终在 DataFusion FilterExec（provider 侧范围/`$ne` 算子声明
/// `Inexact` 剪枝提示——DF54 的 Unsupported 会被挡在 scan 外），本提示只减少数据搬运。
#[derive(Debug, Clone, Default)]
pub struct RangeHint {
    /// 下界（None = 无下界）
    pub low: Option<RangeBound>,
    /// 上界（None = 无上界）
    pub high: Option<RangeBound>,
}

