use serde_json::Value;
// ========================================================================
// FilterOp
// ========================================================================

#[derive(Debug, Clone)]
pub enum FilterOp {
    Eq(Value),
    Ne(Value),
    Gt(f64),
    Gte(f64),
    Lt(f64),
    Lte(f64),
    In(Vec<Value>),
    Nin(Vec<Value>),
    Like(String),
    NotLike(String),
    IsNull(bool),
    Exists(bool),
    Regex(String),
    Between(f64, f64),
    /// 字符串包含（纯 substring 匹配，不转正则）
    Contains(String),
    /// 逻辑 NOR（所有条件都不满足）
    Nor(Vec<Vec<(String, FilterOp)>>),
    /// 类型检查（"string", "number", "bool", "array", "null"）
    Type(String),
    /// 数组包含全部指定元素
    All(Vec<Value>),
    /// 数组长度等于指定值
    Size(usize),
    Not(Vec<(String, FilterOp)>),
    Or(Vec<Vec<(String, FilterOp)>>),
    And(Vec<Vec<(String, FilterOp)>>),
    /// 同一值上多个算子的逻辑 AND（如 `{"$gte": 36, "$lt": 48}`）。
    /// SLT commute 实锤修复（2026-09-04）：此前多算子组合不在 Between 白名单时
    /// 「取第一个 + warning」静默丢条件（`$gte:36` 保留、`$lt:48` 丢弃 →
    /// 错误多返回行）。与 And 的区别：And 的分支是 `(字段, op)` 列表（跨字段），
    /// AllOf 是**同一字段**的裸 op 列表，eval 时对同一个值逐个求值。
    AllOf(Vec<FilterOp>),
    // ── v5.0: 空间谓词 ──────────────────────────────────────
    /// 空间包含：几何体的 MBR 完全落在给定 bbox 内
    /// 参数: (xmin, ymin, xmax, ymax)
    Within(f64, f64, f64, f64),
    /// 空间相交：几何体的 MBR 与给定 bbox 相交
    /// 参数: (xmin, ymin, xmax, ymax)
    Intersects(f64, f64, f64, f64),
    /// KNN 近邻查询：找离给定点最近的 k 个条目
    /// 参数: (x, y, k) —— 行级求值恒为 false，需索引支持
    Near(f64, f64, usize),
}

/// 最大递归深度，防止恶意构造的深度嵌套 JSON 导致栈溢出
pub const MAX_FILTER_DEPTH: usize = 32;

/// PR4 修复：最大总条件数上限，防止宽而浅的过滤器导致内存/CPU 耗尽
pub const MAX_TOTAL_CONDITIONS: usize = 10_000;
