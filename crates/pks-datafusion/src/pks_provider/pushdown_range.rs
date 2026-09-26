use super::*;
pub(crate) fn build_range_hints(
    filters: &[Expr],
    fields: &[FieldDef],
) -> HashMap<String, crate::storage::pks_backend::RangeHint> {
    use crate::storage::pks_backend::{NumericOrStr, RangeHint};

    // 字面量 → 界值（按列 FieldType 定形态；类型不认得 = 该谓词不产界）
    fn bound_value(
        val: &serde_json::Value,
        ft: &FieldType,
        literal: &ScalarValue,
    ) -> Option<NumericOrStr> {
        match ft {
            FieldType::I64 => val.as_i64().map(NumericOrStr::I64),
            FieldType::F64 => val.as_f64().map(NumericOrStr::F64),
            FieldType::String => val.as_str().map(|s| NumericOrStr::Str(s.to_string())),
            FieldType::Decimal { .. } => match literal {
                // DF54 Decimal128(Option<i128>, precision, scale)——字段序是
                // 值/精度/标度（第 2 字段是 precision！曾误当 scale 用，Q6 的
                // 24.00 变 2400e-15 剪光全表）。scale 为 i8 可负，负值无定点
                // 语义 → 不产界
                ScalarValue::Decimal128(Some(v), _, scale) if *scale >= 0 => {
                    Some(NumericOrStr::Decimal128(*v, *scale as u8))
                }
                // 非原生 Decimal 字面量（如字符串形态）不产界——跨形态比较需
                // parse 归一，留待实测有信号再加
                _ => None,
            },
            // Date 列（Date32 日序数）：ISO 串字面量 → days（与
            // build_scan_predicates 同源 iso_to_days 语义；转换失败不产界）。
            // zone 侧 signed_int_of 已认 ColumnValue::Date（zone_map.rs），
            // I64 臂天然可比——此前 Date 落 _ => None，日期范围谓词从未产
            // hint，Q15 全年窗口仍 2346 块全扫（BATCH-15 七期实测）。
            FieldType::Date => match literal {
                datafusion::scalar::ScalarValue::Utf8(Some(s)) => crate::datafusion::arrow_conv::iso_to_days(s)
                    .map(|d| NumericOrStr::I64(d as i64)),
                // DF 优化器可能已 coerce 成 Date32 字面量（i32 日序数）
                datafusion::scalar::ScalarValue::Date32(Some(d)) => {
                    Some(NumericOrStr::I64(*d as i64))
                }
                _ => None,
            },
            // Bool/Json/Bytes/时间列等：不走列直出剪枝（时间列在建表侧多为
            // String，走上面的 Str 分支）
            _ => None,
        }
    }

    let field_types: HashMap<&str, &FieldType> = fields
        .iter()
        .map(|f| (f.name.as_str(), &f.field_type))
        .collect();
    // BATCH-15 七期：AND 合取树先扁平化再逐谓词提取——此前 filters.iter()
    // 只认顶层单算子，`c >= a AND c < b` 整棵被丢（Q15 日期窗口谓词从未产
    // hint 的另一半根因；DF 下推的 filters 本就是合取范式，逐层剥 And 即可）。
    // 深度防御上限 64 层（畸形树防栈溢出，实际 DF 计划树深度个位数）。
    fn flatten_conjuncts<'e>(e: &'e Expr, out: &mut Vec<&'e Expr>, depth: usize) {
        if depth > 64 {
            return; // 畸形嵌套——放弃深层，浅层已收集的谓词照常工作
        }
        if let Expr::BinaryExpr(be) = e
            && be.op == Operator::And
        {
            flatten_conjuncts(&be.left, out, depth + 1);
            flatten_conjuncts(&be.right, out, depth + 1);
        } else {
            out.push(e);
        }
    }
    let mut conjuncts: Vec<&Expr> = Vec::with_capacity(filters.len());
    for f in filters {
        flatten_conjuncts(f, &mut conjuncts, 0);
    }
    // 字面量随谓词保留（Decimal128 不在 JSON 里，须从 ScalarValue 取）
    let parsed: Vec<(String, String, serde_json::Value, &ScalarValue)> = conjuncts
        .iter()
        .filter_map(|e| try_push_filter_with_scalar(e))
        .collect();

    let mut hints: HashMap<String, RangeHint> = HashMap::new();
    for (col, op, val, lit) in parsed {
        let Some(ft) = field_types.get(col.as_str()) else {
            continue; // 列不在本表 schema（隐藏列/别名）——不产界
        };
        let Some(v) = bound_value(&val, ft, lit) else {
            continue;
        };
        let entry = hints.entry(col).or_default();
        match op.as_str() {
            "$gte" => tighten_low(&mut entry.low, RangeBound::Inclusive(v)),
            "$gt" => tighten_low(&mut entry.low, RangeBound::Exclusive(v)),
            "$lte" => tighten_high(&mut entry.high, RangeBound::Inclusive(v)),
            "$lt" => tighten_high(&mut entry.high, RangeBound::Exclusive(v)),
            "$eq" => {
                tighten_low(&mut entry.low, RangeBound::Inclusive(v.clone()));
                tighten_high(&mut entry.high, RangeBound::Inclusive(v));
            }
            _ => {}
        }
    }
    hints
}

/// 同侧下界收紧：留更紧（更大）的界。不同闭开性比较：同值时 Inclusive 更紧
/// （区间更小）——`c > 5 AND c >= 5` 的交集是 `(5, ∞)`，故 Exclusive 优先保留。
pub(crate) fn tighten_low(slot: &mut Option<RangeBound>, cand: RangeBound) {
    match slot.take() {
        None => *slot = Some(cand),
        Some(old) => *slot = Some(match (old, cand) {
            (a, b) if bound_key(&a) > bound_key(&b) => a,
            (a, b) if bound_key(&a) < bound_key(&b) => b,
            // 界值相等：Exclusive 更紧
            (a, b) => {
                if matches!(a, RangeBound::Exclusive(_)) {
                    a
                } else {
                    b
                }
            }
        }),
    }
}

/// 同侧上界收紧：留更紧（更小）的界；界值相等时 Exclusive 更紧。
pub(crate) fn tighten_high(slot: &mut Option<RangeBound>, cand: RangeBound) {
    match slot.take() {
        None => *slot = Some(cand),
        Some(old) => *slot = Some(match (old, cand) {
            (a, b) if bound_key(&a) < bound_key(&b) => a,
            (a, b) if bound_key(&a) > bound_key(&b) => b,
            (a, b) => {
                if matches!(a, RangeBound::Exclusive(_)) {
                    a
                } else {
                    b
                }
            }
        }),
    }
}

/// 界值的可比键（f64 折算仅用于同侧排序——i64/u64 安全，Decimal i128 在
/// 2^53 外失真但仅影响"两个 hint 谁更紧"的取舍，剪枝正确性不依赖于此：
/// 取错更松的界 = 多扫，不漏扫）。
pub(crate) fn bound_key(b: &RangeBound) -> f64 {
    match b {
        RangeBound::Inclusive(v) | RangeBound::Exclusive(v) => match v {
            NumericOrStr::I64(x) => *x as f64,
            NumericOrStr::U64(x) => *x as f64,
            NumericOrStr::F64(x) => *x,
            NumericOrStr::Decimal128(raw, scale) => {
                *raw as f64 / 10f64.powi(*scale as i32)
            }
            // Str 无数值键——同列 Str 多界（罕见）靠相等判断退化为后到优先
            NumericOrStr::Str(s) => s.parse::<f64>().unwrap_or(f64::NAN),
        },
    }
}

/// 尝试把单个 DataFusion `Expr` 比较谓词翻成 `(列名, "$op", 值)`。
/// 支持 `列 op 字面量`（=,!=,<,<=,>,>=）；字面量在左 / 列 op 列 / 其它返回 None（DataFusion 兜底）。
/// plan38 C 案：`列 op 标量` 谓词 → ScanPredicate（PksScanExec 物化前裁剪）。
/// 复用 try_push_filter_with_scalar 的解析（列在左、六算子）；按 FieldType
/// 预筛可比性（I64/F64/Date 数值域；String 仅 Eq/NotEq）。解析不出的谓词
/// 静默跳过（FilterExec 兜底）。Date 字面量（Utf8 'YYYY-MM-DD'）由 scan 侧
/// Date 列（Date32 日序数）语义：字面量 ISO 串转日序数（iso_to_days 与
/// build_range_hints 的 Date 臂同源；转换失败跳过该谓词）。
pub(crate) fn build_scan_predicates(
    filters: &[Expr],
    out_fields: &[crate::entity::FieldDef],
) -> Vec<crate::datafusion::arrow_conv::ScanPredicate> {
    use crate::datafusion::arrow_conv::{PredValue, PredicateOp, ScanPredicate};
    let mut out = Vec::new();
    for f in filters {
        let Some((col, op, _json, scalar)) = try_push_filter_with_scalar(f) else {
            continue;
        };
        // 谓词列必须在输出列集（DataFusion 语义：FilterExec 引用投影列；
        // hidden 列 / 被裁列不参与）
        let Some(fd) = out_fields.iter().find(|fd| fd.name == col) else {
            continue;
        };
        let op = match op.as_str() {
            "$eq" => PredicateOp::Eq,
            "$ne" => PredicateOp::NotEq,
            "$lt" => PredicateOp::Lt,
            "$lte" => PredicateOp::LtEq,
            "$gt" => PredicateOp::Gt,
            "$gte" => PredicateOp::GtEq,
            _ => continue,
        };
        let value = match (&fd.field_type, scalar) {
            // 数值域列：Int/Float 字面量皆入 f64 域比较
            (
                crate::entity::FieldType::I64
                | crate::entity::FieldType::Serial
                | crate::entity::FieldType::F64,
                datafusion::scalar::ScalarValue::Int64(Some(v)),
            ) => PredValue::F64(*v as f64),
            (
                crate::entity::FieldType::I64
                | crate::entity::FieldType::Serial
                | crate::entity::FieldType::F64,
                datafusion::scalar::ScalarValue::Float64(Some(v)),
            ) => PredValue::F64(*v),
            // Date 列（Date32 日序数）：ISO 串字面量 → days 转换（与
            // build_range_hints 同源语义；转换失败不下推该谓词）
            (
                crate::entity::FieldType::Date,
                datafusion::scalar::ScalarValue::Utf8(Some(s)),
            ) => match crate::datafusion::arrow_conv::iso_to_days(s) {
                Some(d) => PredValue::F64(d as f64),
                None => continue,
            },
            // 字符串列：仅等值/不等
            (
                crate::entity::FieldType::String | crate::entity::FieldType::Enum { .. },
                datafusion::scalar::ScalarValue::Utf8(Some(s)),
            ) if matches!(op, PredicateOp::Eq | PredicateOp::NotEq) => {
                PredValue::Str(s.clone())
            }
            _ => continue, // 类型不匹配：不下推（FilterExec 兜底）
        };
        out.push(ScanPredicate {
            column: col,
            op,
            value,
        });
    }
    out
}

