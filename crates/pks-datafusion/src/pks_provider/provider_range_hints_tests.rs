use super::*;
use crate::storage::pks_backend::RangeHint;
use datafusion::common::Column;
use datafusion::logical_expr::BinaryExpr;
use pks_common::entity::{EntityDef, FieldDef, FieldType};

fn col_expr(name: &str) -> Expr {
    Expr::Column(Column::from_name(name))
}
fn lit_i64(v: i64) -> Expr {
    Expr::Literal(ScalarValue::Int64(Some(v)), None)
}
fn bin(op: Operator, l: Expr, r: Expr) -> Expr {
    Expr::BinaryExpr(BinaryExpr { left: Box::new(l), op, right: Box::new(r) })
}
fn fields() -> Vec<FieldDef> {
    vec![
        FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
        FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        FieldDef { name: "s".into(), field_type: FieldType::String, ..Default::default() },
        FieldDef { name: "m".into(), field_type: FieldType::Decimal { precision: 38, scale: 2 }, ..Default::default() },
        FieldDef { name: "d".into(), field_type: FieldType::Date, ..Default::default() },
    ]
}

#[test]
fn between_expansion_merges_to_interval() {
    // v >= 10 AND v <= 20 → low=Inclusive(10), high=Inclusive(20)（同列合并取交集）
    let fs = vec![
        bin(Operator::GtEq, col_expr("v"), lit_i64(10)),
        bin(Operator::LtEq, col_expr("v"), lit_i64(20)),
    ];
    let hints = build_range_hints(&fs, &fields());
    let h = hints.get("v").unwrap();
    assert_eq!(h.low, Some(RangeBound::Inclusive(NumericOrStr::I64(10))));
    assert_eq!(h.high, Some(RangeBound::Inclusive(NumericOrStr::I64(20))));
}

#[test]
fn eq_produces_point_interval_ne_produces_none() {
    let fs = vec![bin(Operator::Eq, col_expr("v"), lit_i64(7))];
    let h = build_range_hints(&fs, &fields()).get("v").unwrap().clone();
    assert_eq!(h.low, Some(RangeBound::Inclusive(NumericOrStr::I64(7))));
    assert_eq!(h.high, Some(RangeBound::Inclusive(NumericOrStr::I64(7))));
    // $ne 不产界（entry 先建空条目——low/high 全 None 等价无剪枝，行为无害）
    let fs = vec![bin(Operator::NotEq, col_expr("v"), lit_i64(7))];
    let hints = build_range_hints(&fs, &fields());
    let h = hints.get("v").unwrap();
    assert!(h.low.is_none() && h.high.is_none(), "$ne 双界全空");
}

#[test]
fn string_col_lexicographic_bound() {
    // YYYY-MM-DD 定长格式字典序 = 时间序
    let lit = Expr::Literal(ScalarValue::Utf8(Some("1998-09-02".into())), None);
    let fs = vec![bin(Operator::GtEq, col_expr("s"), lit)];
    let h = build_range_hints(&fs, &fields()).get("s").unwrap().clone();
    assert_eq!(
        h.low,
        Some(RangeBound::Inclusive(NumericOrStr::Str("1998-09-02".into())))
    );
}

#[test]
fn decimal_precise_bound_field_order_anchor() {
    // DF54 Decimal128(Option<i128>, precision, scale)——第 2 字段是 precision！
    // 曾误当 scale 用（Q6 的 24.00 变 2400e-15 剪光全表）。此断言是字段序回归锚。
    let lit = Expr::Literal(ScalarValue::Decimal128(Some(2400), 38, 2), None);
    let fs = vec![bin(Operator::Eq, col_expr("m"), lit)];
    let h = build_range_hints(&fs, &fields()).get("m").unwrap().clone();
    assert_eq!(
        h.low,
        Some(RangeBound::Inclusive(NumericOrStr::Decimal128(2400, 2))),
        "值 2400 scale 2 = 24.00（precision/scale 字段序实锤）"
    );
    // 非 Decimal 字面量对 Decimal 列不产界
    let lit_i = Expr::Literal(ScalarValue::Int64(Some(24)), None);
    let fs = vec![bin(Operator::Eq, col_expr("m"), lit_i)];
    assert!(build_range_hints(&fs, &fields()).get("m").is_none());
}

#[test]
fn unknown_col_and_unbound_types_skipped() {
    // 列不在 schema（隐藏列/别名）不产界
    let fs = vec![bin(Operator::Gt, col_expr("ghost"), lit_i64(1))];
    assert!(build_range_hints(&fs, &fields()).is_empty());
    // Bool/Json 等不走列直出剪枝
    let fs = vec![bin(Operator::Gt, col_expr("d"), lit_i64(1))];
    assert!(build_range_hints(&fs, &fields()).get("d").is_none());
}

#[test]
fn tighten_low_high_take_tighter_exclusive_wins_ties() {
    let mut low: Option<RangeBound> = None;
    tighten_low(&mut low, RangeBound::Inclusive(NumericOrStr::I64(5)));
    assert_eq!(low, Some(RangeBound::Inclusive(NumericOrStr::I64(5))));
    // 更大者更紧
    tighten_low(&mut low, RangeBound::Inclusive(NumericOrStr::I64(8)));
    assert_eq!(low, Some(RangeBound::Inclusive(NumericOrStr::I64(8))));
    // 同值：Exclusive 更紧（区间更小）
    tighten_low(&mut low, RangeBound::Exclusive(NumericOrStr::I64(8)));
    assert_eq!(low, Some(RangeBound::Exclusive(NumericOrStr::I64(8))));
    // 高界镜像：更小者更紧
    let mut high: Option<RangeBound> = Some(RangeBound::Inclusive(NumericOrStr::I64(20)));
    tighten_high(&mut high, RangeBound::Inclusive(NumericOrStr::I64(10)));
    assert_eq!(high, Some(RangeBound::Inclusive(NumericOrStr::I64(10))));
    tighten_high(&mut high, RangeBound::Exclusive(NumericOrStr::I64(10)));
    assert_eq!(high, Some(RangeBound::Exclusive(NumericOrStr::I64(10))));
}

#[test]
fn bound_key_decimal_scaled() {
    assert_eq!(
        bound_key(&RangeBound::Inclusive(NumericOrStr::Decimal128(2400, 2))),
        24.0,
        "scale 感知折算"
    );
    assert_eq!(bound_key(&RangeBound::Exclusive(NumericOrStr::I64(-3))), -3.0);
    assert!(bound_key(&RangeBound::Inclusive(NumericOrStr::Str("abc".into()))).is_nan());
}

#[test]
fn scan_predicates_type_matrix() {
    // I64 列 + Int64 字面量 → F64 域谓词
    let fs = vec![bin(Operator::Gt, col_expr("v"), lit_i64(5))];
    let ps = build_scan_predicates(&fs, &fields());
    assert_eq!(ps.len(), 1);
    assert_eq!(ps[0].column, "v");
    assert!(matches!(ps[0].op, crate::datafusion::arrow_conv::PredicateOp::Gt));
    assert!(matches!(ps[0].value, crate::datafusion::arrow_conv::PredValue::F64(x) if x == 5.0));
    // Date 列 + ISO 串 → 日序数（15871 = 2013-06-15）
    let lit = Expr::Literal(ScalarValue::Utf8(Some("2013-06-15".into())), None);
    let fs = vec![bin(Operator::Eq, col_expr("d"), lit)];
    let ps = build_scan_predicates(&fs, &fields());
    assert_eq!(ps.len(), 1);
    assert!(matches!(ps[0].value, crate::datafusion::arrow_conv::PredValue::F64(x) if x == 15871.0));
    // String 列 + Int64 字面量 → 类型不匹配跳过
    let fs = vec![bin(Operator::Gt, col_expr("s"), lit_i64(5))];
    assert!(build_scan_predicates(&fs, &fields()).is_empty());
    // 谓词列不在 out_fields → 跳过（hidden/被裁列）
    let fs = vec![bin(Operator::Gt, col_expr("ghost"), lit_i64(5))];
    assert!(build_scan_predicates(&fs, &fields()).is_empty());
}
