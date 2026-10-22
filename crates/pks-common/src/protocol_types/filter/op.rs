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
    /// 大小写无关 LIKE（SQL `ILike` 语义）；求值走 `wildcard_match_ci`。
    ILike(String),
    NotILike(String),
    IsNull(bool),
    Exists(bool),
    Regex(String),
    Between(f64, f64),
    // ── 字符串范围谓词（plan66 S9，2026-10-22）：ISO 日期串等可字典序比较的
    //    字符串域范围承载。此前 f64 单态（BATCH-104 §一）：date 列范围谓词
    //    `f1 < '1997-01-01'` 在 parse_numeric_op 降级 Between(NaN,NaN) 永假，
    //    DSQP 面 0 行 ≠ DF 字典序——差分语料范围类整族暂裁。新变体只走
    //    字典序比较，不进 SIMD/GPU 数值 kernel（scan_kernels 遇到返回 None
    //    回退行级）。
    StrGt(String),
    StrGte(String),
    StrLt(String),
    StrLte(String),
    /// 闭区间 [lo, hi]（SQL BETWEEN 字符串域语义）
    StrBetween(String, String),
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

#[cfg(test)]
mod tests {
    use super::*;

    // ── 防护常量契约（parser 与执行面共同依赖，漂移即安全事故）──

    #[test]
    fn max_filter_depth_pins_defense_line() {
        // 防恶意深嵌套 JSON 的递归深度闸；下调会拒合法过滤器，
        // 上调会放大栈溢出面。当前安全线钉死 32。
        assert_eq!(MAX_FILTER_DEPTH, 32);
    }

    #[test]
    fn max_total_conditions_pins_defense_line() {
        // 防"宽而浅"过滤器 CPU/内存耗尽；PR4 修复的一部分。
        assert_eq!(MAX_TOTAL_CONDITIONS, 10_000);
    }

    // ── FilterOp 基础语义 ───────────────────────────────────────

    #[test]
    fn filter_op_is_debug_and_clone() {
        let ops = vec![
            FilterOp::Eq(Value::String("a".into())),
            FilterOp::Ne(Value::Null),
            FilterOp::Gt(1.0),
            FilterOp::Gte(2.0),
            FilterOp::Lt(3.0),
            FilterOp::Lte(4.0),
            FilterOp::In(vec![Value::from(1)]),
            FilterOp::Nin(vec![Value::from(2)]),
            FilterOp::Like("%x%".into()),
            FilterOp::NotLike("y%".into()),
            FilterOp::ILike("%x%".into()),
            FilterOp::NotILike("y%".into()),
            FilterOp::IsNull(true),
            FilterOp::Exists(false),
            FilterOp::Regex("^a".into()),
            FilterOp::Between(1.0, 2.0),
            FilterOp::Contains("sub".into()),
            FilterOp::Nor(vec![]),
            FilterOp::Type("string".into()),
            FilterOp::All(vec![]),
            FilterOp::Size(3),
            FilterOp::Not(vec![]),
            FilterOp::Or(vec![]),
            FilterOp::And(vec![]),
            FilterOp::AllOf(vec![FilterOp::Gt(0.0), FilterOp::Lt(9.0)]),
            FilterOp::Within(0.0, 0.0, 1.0, 1.0),
            FilterOp::Intersects(0.0, 0.0, 1.0, 1.0),
            FilterOp::Near(0.0, 0.0, 5),
        ];
        for op in ops {
            // Debug 可格式化且 clone 后结构保留
            let cloned = op.clone();
            assert!(format!("{:?}", cloned).len() > 0);
        }
    }

    #[test]
    fn filter_op_nested_variants_hold_structure() {
        // AllOf：同一字段多算子 AND（SLT commute 修复语义载体）
        let all_of = FilterOp::AllOf(vec![FilterOp::Gte(36.0), FilterOp::Lt(48.0)]);
        if let FilterOp::AllOf(inner) = &all_of {
            assert_eq!(inner.len(), 2);
        } else {
            panic!("AllOf 结构破坏");
        }

        // 空间谓词四元组参数有序：(xmin, ymin, xmax, ymax)
        if let FilterOp::Within(xmin, ymin, xmax, ymax) = FilterOp::Within(1.0, 2.0, 3.0, 4.0) {
            assert_eq!((xmin, ymin, xmax, ymax), (1.0, 2.0, 3.0, 4.0));
        } else {
            panic!("Within 结构破坏");
        }

        // Near：(x, y, k)，k 为 usize
        if let FilterOp::Near(x, y, k) = FilterOp::Near(5.0, 6.0, 10) {
            assert_eq!((x, y, k), (5.0, 6.0, 10));
        } else {
            panic!("Near 结构破坏");
        }
    }

    #[test]
    fn filter_op_between_bounds_are_ordered_pair() {
        if let FilterOp::Between(lo, hi) = FilterOp::Between(-2.5, 7.5) {
            assert!(lo < hi, "Between 语义要求 lo < hi 由调用方保证");
        } else {
            panic!("Between 结构破坏");
        }
    }
}
