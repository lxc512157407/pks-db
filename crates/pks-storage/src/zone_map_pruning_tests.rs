//! zone_map.rs 补测（38%→）：may_contain/overlaps_range 语义矩阵
//! 重点：NaN 保守 true / Str 字典序区间 / epsilon 容差 / null 语义

mod zone_map_tests {
    use crate::zone_map::ZoneMap;
    use pks_common::column_value::ColumnValue;

    fn zm(min: ColumnValue, max: ColumnValue) -> ZoneMap {
        ZoneMap {
            min,
            max,
            null_count: 0,
            distinct_count: 0,
        }
    }

    #[test]
    fn numeric_inside_outside() {
        let z = zm(ColumnValue::I64(10), ColumnValue::I64(20));
        assert!(z.may_contain(&ColumnValue::I64(15)));
        assert!(z.may_contain(&ColumnValue::I64(10)), "边界 min 含");
        assert!(z.may_contain(&ColumnValue::I64(20)), "边界 max 含");
        assert!(!z.may_contain(&ColumnValue::I64(9)));
        assert!(!z.may_contain(&ColumnValue::I64(21)));
    }

    /// NaN 保守 true（BUG-13 修复语义：假阴性是严重错误）
    #[test]
    fn nan_conservative_true() {
        let z = zm(
            ColumnValue::F64(1.0),
            ColumnValue::F64(2.0),
        );
        assert!(z.may_contain(&ColumnValue::F64(f64::NAN)), "NaN 查询值保守 true");
        // NaN 边界的 zone
        let znan = zm(ColumnValue::F64(f64::NAN), ColumnValue::F64(2.0));
        assert!(znan.may_contain(&ColumnValue::F64(1.5)), "NaN 边界保守 true");

        // overlaps_range 同语义
        assert!(z.overlaps_range(&ColumnValue::F64(f64::NAN), &ColumnValue::F64(1.5)));
    }

    /// Str 字典序区间判定（BUG-FIX：绑定顺序曾反）
    #[test]
    fn string_lexicographic_range() {
        let z = zm(ColumnValue::Str("apple".into()), ColumnValue::Str("banana".into()));
        assert!(z.may_contain(&ColumnValue::Str("avocado".into())));
        assert!(z.may_contain(&ColumnValue::Str("apple".into())), "边界含");
        assert!(!z.may_contain(&ColumnValue::Str("cherry".into())));
        assert!(!z.may_contain(&ColumnValue::Str("ant".into())));
    }

    /// epsilon 容差：0.1+0.2 vs 0.3 不假阴性
    #[test]
    fn epsilon_tolerance() {
        let z = zm(ColumnValue::F64(0.0), ColumnValue::F64(0.1 + 0.2));
        assert!(z.may_contain(&ColumnValue::F64(0.3)), "浮点容差内应含");
    }

    /// overlaps_range 区间交判定
    #[test]
    fn range_overlap_matrix() {
        let z = zm(ColumnValue::I64(10), ColumnValue::I64(20));
        // 相交
        assert!(z.overlaps_range(&ColumnValue::I64(15), &ColumnValue::I64(25)));
        assert!(z.overlaps_range(&ColumnValue::I64(5), &ColumnValue::I64(12)));
        // 包含
        assert!(z.overlaps_range(&ColumnValue::I64(5), &ColumnValue::I64(25)));
        // 相离
        assert!(!z.overlaps_range(&ColumnValue::I64(21), &ColumnValue::I64(30)));
        assert!(!z.overlaps_range(&ColumnValue::I64(1), &ColumnValue::I64(9)));
        // 边界贴合（epsilon 内）
        assert!(z.overlaps_range(&ColumnValue::I64(20), &ColumnValue::I64(30)));
    }

    /// null_count>0 时 null 查询值保守 true
    #[test]
    fn null_semantics() {
        let mut z = zm(ColumnValue::I64(1), ColumnValue::I64(9));
        z.null_count = 3;
        assert!(z.may_contain(&ColumnValue::Null), "有 null 的块对 Null 查询保守 true");
    }

    /// Debug 输出（ZoneMap 手写 Debug）
    #[test]
    fn debug_format() {
        let z = zm(ColumnValue::I64(1), ColumnValue::I64(9));
        let s = format!("{:?}", z);
        assert!(s.contains("ZoneMap"), "Debug 应含结构名");
    }

    /// mixed 类型（zone 是数值、查询是 Str）→ 保守 true
    #[test]
    fn mixed_family_conservative() {
        let z = zm(ColumnValue::I64(1), ColumnValue::I64(9));
        assert!(z.may_contain(&ColumnValue::Str("x".into())), "跨家族保守 true");
        // Bool 家族保守
        assert!(z.may_contain(&ColumnValue::Bool(true)));
    }
}
