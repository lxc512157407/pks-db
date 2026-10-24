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
/// C-2（2026-10-21）：JSONB/数组 包含谓词的**倒排/ZoneMap 索引选择**识别。
///
/// PG `jsonb @> '...'` / `col ? 'k'` / `?|` / `?&` 与数组 `&&` / `@>` 在 parse
/// 期已被 `df_jsonop` / `pks_expr_planner` 改写为 UDF 调用
/// （`json_contains` / `jsonb_exists` / `jsonb_exists_any` / `jsonb_exists_all`，
/// 见 `df_jsonop.rs` 改写表）。本函数把这些 UDF 谓词在**规划器下推阶段**识别为
/// "可走倒排/ZoneMap 索引"，产出 [`InvertedIndexSelection`] 交由 `scan_impl`
/// 携带进 `PksScanExec`（EXPLAIN 可见），完成审计 §七 C-2 命名的"索引选择"接线。
///
/// 识别口径（与 `build_range_hints` 同源：先扁平化 AND 合取，再逐谓词解析）：
/// - 谓词 = `Expr::ScalarFunction`，且 `func.name()` ∈ 上述四 UDF；
/// - 第一参 = `Expr::Column(col)`（命中本表列）；第二参 = 字面量（探测值）；
/// - 列类型 = `Json` / `Array{..}`（包含谓词的自然列），**或**列已声明
///   `indexed`（倒排 FieldPostingIndex）/ `zone_map`（ZoneMap）→ 视为索引可服务。
///
/// 注：现有 `FieldPostingIndex` 是整列等值 posting，服务 JSON **内部键** 需新建
/// JSON 键 GIN 倒排（高风险专项，见审计 §八 C-2 收尾说明）。本函数只做"索引选择"
/// 识别与携带，不替存储内核决策；识别后是否真用持久化倒排由后续切块落地。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InvertedIndexKind {
    /// `jsonb @> '...'` / 数组 `col @> '...'` → `json_contains`。
    JsonContains,
    /// `col ? 'k'` → `jsonb_exists`（顶层键存在）。
    JsonExists,
    /// `col ?| array['k1','k2']` → `jsonb_exists_any`（任一键存在）。
    JsonExistsAny,
    /// `col ?& array['k1','k2']` → `jsonb_exists_all`（全部键存在）。
    JsonExistsAll,
}

impl InvertedIndexKind {
    /// 由 UDF 名映射（见 `df_jsonop.rs` 改写表 1:1）。
    fn from_udf_name(name: &str) -> Option<Self> {
        match name {
            "json_contains" => Some(InvertedIndexKind::JsonContains),
            "jsonb_exists" => Some(InvertedIndexKind::JsonExists),
            "jsonb_exists_any" => Some(InvertedIndexKind::JsonExistsAny),
            "jsonb_exists_all" => Some(InvertedIndexKind::JsonExistsAll),
            _ => None,
        }
    }

    /// 人类可读标签（EXPLAIN / 追踪用）。
    pub(crate) fn label(&self) -> &'static str {
        match self {
            InvertedIndexKind::JsonContains => "@>",
            InvertedIndexKind::JsonExists => "?",
            InvertedIndexKind::JsonExistsAny => "?|",
            InvertedIndexKind::JsonExistsAll => "?&",
        }
    }
}

/// 单个包含谓词的倒排/ZoneMap 索引选择。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InvertedIndexSelection {
    /// 命中列名。
    pub(crate) column: String,
    /// 包含谓词种类（决定走哪种倒排探针）。
    pub(crate) kind: InvertedIndexKind,
    /// 探测值（字面量文本，如 `'{"a":1}'` / `'k'` / `array['k1','k2']`）。
    pub(crate) probe: String,
    /// 该列是否已有持久化倒排（FieldPostingIndex，`indexed=true`）——决定
    /// 选择能否立即命中持久化索引，还是待 JSON 键 GIN 切块。
    pub(crate) has_inverted_index: bool,
}

/// 识别 filters 中的 JSONB/数组 包含谓词，产出倒排/ZoneMap 索引选择列表。
///
/// 与 `build_range_hints` 同源：先扁平化 AND 合取树（深度上限 64），再逐谓词解析。
pub(crate) fn build_inverted_index_selections(
    filters: &[Expr],
    fields: &[FieldDef],
) -> Vec<InvertedIndexSelection> {
    fn flatten_conjuncts<'e>(e: &'e Expr, out: &mut Vec<&'e Expr>, depth: usize) {
        if depth > 64 {
            return;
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
    let field_types: HashMap<&str, &FieldType> = fields
        .iter()
        .map(|f| (f.name.as_str(), &f.field_type))
        .collect();
    let field_flags: HashMap<&str, (bool, bool, bool)> = fields
        .iter()
        .map(|f| (f.name.as_str(), (f.indexed, f.zone_map, f.json_gin)))
        .collect();

    let mut conjuncts: Vec<&Expr> = Vec::new();
    for f in filters {
        flatten_conjuncts(f, &mut conjuncts, 0);
    }

    let mut out = Vec::new();
    for f in conjuncts {
        // 仅识别 ScalarFunction 形态（json_contains / jsonb_exists* 改写产物）。
        let Expr::ScalarFunction(scalar_fn) = f else {
            continue;
        };
        let Some(kind) = InvertedIndexKind::from_udf_name(scalar_fn.func.name()) else {
            continue;
        };
        // 第一参必须是列引用。
        let Some(Expr::Column(col)) = scalar_fn.args.first() else {
            continue;
        };
        let col_name = col.name.clone();
        // 列必须在本表 schema 内。
        let Some(ft) = field_types.get(col_name.as_str()) else {
            continue;
        };
        // 列类型须为 JSON 或数组（包含谓词的自然承载列），或已声明倒排/ZoneMap。
        let is_json_or_array = matches!(ft, FieldType::Json | FieldType::Array { .. });
        let (indexed, zone_map, json_gin) = field_flags
            .get(col_name.as_str())
            .copied()
            .unwrap_or((false, false, false));
        if !is_json_or_array && !indexed && !zone_map && !json_gin {
            continue;
        }
        // 第二参 = 探测字面量（优先取 Utf8 真实值，否则取表达式文本）。
        let probe = match scalar_fn.args.get(1) {
            Some(Expr::Literal(datafusion::scalar::ScalarValue::Utf8(Some(s)), _))
            | Some(Expr::Literal(datafusion::scalar::ScalarValue::LargeUtf8(Some(s)), _)) => {
                s.clone()
            }
            Some(other) => other.to_string(),
            None => continue, // 探测值缺失 → 无法索引选择
        };
        out.push(InvertedIndexSelection {
            column: col_name,
            kind,
            probe,
            has_inverted_index: indexed || json_gin,
        });
    }
    out
}

/// C-2：`InvertedIndexSelection` → 存储层 `GinProbe`（探测键规范化解析）。
///
/// 键规范化与建侧共用 `pks_common::storage_backend::gin_canonical_key`
/// （单一实现），保证 posting 键与探测键字面一致——剪枝方向安全的前提。
///
/// 解析口径（无法可靠解析 → 不产探测，FilterExec 兜底，方向安全）：
/// - `JsonExists`（`?`）：探测键 = 原文单键；
/// - `JsonExistsAny/All`（`?|`/`?&`）：JSON 数组 / PG text-array `{"a","b"}`
///   两种字面形态；含转义或解析失败 → 放弃（不剪不漏）；
/// - `JsonContains`（`@>`）：探测值为 JSON 文档——对象 → top-level 键
///   （all）；数组 → 全标量元素 → 规范键（all，键空间已含嵌套下钻与标量
///   自键，必要条件无漏）；标量 → 自身规范键；其它 → 放弃。
pub(crate) fn gin_probes_from_selections(
    sels: &[InvertedIndexSelection],
) -> Vec<pks_common::storage_backend::GinProbe> {
    use pks_common::storage_backend::{gin_canonical_key, GinProbe};
    use serde_json::Value as J;

    fn parse_text_array(s: &str) -> Option<Vec<String>> {
        let inner = s.trim().strip_prefix('{')?.strip_suffix('}')?;
        if inner.trim().is_empty() {
            return Some(Vec::new());
        }
        inner.split(',').map(|e| {
            let e = e.trim();
            if e.contains('\\') {
                return None; // 转义形态解析不可靠 → 放弃（不剪不漏）
            }
            let unquoted = e
                .strip_prefix('"')
                .and_then(|x| x.strip_suffix('"'))
                .unwrap_or(e);
            Some(unquoted.to_string())
        }).collect()
    }
    fn parse_json_string_array(s: &str) -> Option<Vec<String>> {
        let v: J = serde_json::from_str(s).ok()?;
        match v {
            J::Array(items) => items
                .into_iter()
                .map(|it| match it {
                    J::String(s) => Some(s),
                    _ => None,
                })
                .collect(),
            _ => None,
        }
    }

    let mut out = Vec::new();
    for s in sels {
        let probe = match s.kind {
            InvertedIndexKind::JsonExists => vec![s.probe.clone()],
            InvertedIndexKind::JsonExistsAny | InvertedIndexKind::JsonExistsAll => {
                match parse_json_string_array(&s.probe).or_else(|| parse_text_array(&s.probe)) {
                    Some(keys) if !keys.is_empty() => keys,
                    _ => continue, // 空集/解析失败：?| 空=f 全剪、?& 空=t 全放——
                    // 语义相反且都无键可探，统一交 FilterExec 兜底
                }
            }
            InvertedIndexKind::JsonContains => {
                let Ok(v) = serde_json::from_str::<J>(&s.probe) else {
                    continue;
                };
                match v {
                    J::Object(map) if !map.is_empty() => map.keys().cloned().collect(),
                    J::Array(items) if !items.is_empty() => items
                        .into_iter()
                        .map(|it| gin_canonical_key(&it))
                        .collect(),
                    J::Object(_) | J::Array(_) => continue, // 空 {} / []：vacuous
                    scalar => vec![gin_canonical_key(&scalar)], // 标量探测：标量行自键覆盖
                }
            }
        };
        if probe.is_empty() {
            continue;
        }
        out.push(GinProbe {
            column: s.column.clone(),
            keys: probe,
            all: !matches!(s.kind, InvertedIndexKind::JsonExistsAny),
        });
    }
    out
}

/// 同侧下界收紧：留更紧（更大）的界。不同闭开性比较：同值时 Inclusive 更紧
/// （区间更小——`c > 5 AND c >= 5` 的交集是 `(5, ∞)`，故 Exclusive 优先保留）。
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

#[cfg(all(test, feature = "sql-compat"))]
mod inverted_index_selection_tests {
    use super::*;
    use crate::entity::field::{FieldDef, FieldType};
    use crate::sql_compat::jsonb_functions::{
        json_contains_udf, jsonb_exists_all_udf, jsonb_exists_any_udf, jsonb_exists_udf,
    };
    use datafusion::common::Column;
    use datafusion::logical_expr::expr::ScalarFunction;
    use datafusion::logical_expr::{Expr, Operator, ScalarUDF};
    use datafusion::scalar::ScalarValue;
    use std::sync::Arc;

    fn fd(name: &str, ft: FieldType, indexed: bool, zone_map: bool) -> FieldDef {
        let mut f = FieldDef {
            name: name.into(),
            field_type: ft,
            ..Default::default()
        };
        f.indexed = indexed;
        f.zone_map = zone_map;
        f
    }

    fn sf_udf(func: ScalarUDF, col: &str, probe: &str) -> Expr {
        Expr::ScalarFunction(ScalarFunction {
            func: Arc::new(func),
            args: vec![
                Expr::Column(Column::from_name(col.to_string())),
                Expr::Literal(ScalarValue::Utf8(Some(probe.to_string())), None),
            ],
        })
    }

    #[test]
    fn json_contains_on_json_column_selected() {
        let fields = vec![fd("j", FieldType::Json, false, false)];
        let filters = vec![sf_udf(json_contains_udf(), "j", "{\"a\":1}")];
        let sels = build_inverted_index_selections(&filters, &fields);
        assert_eq!(sels.len(), 1, "jsonb @> 应包含谓词应被识别");
        assert_eq!(sels[0].column, "j");
        assert_eq!(sels[0].kind, InvertedIndexKind::JsonContains);
        assert_eq!(sels[0].probe, "{\"a\":1}");
        assert!(!sels[0].has_inverted_index);
    }

    #[test]
    fn jsonb_exists_on_indexed_column_flagged() {
        let fields = vec![fd("tags", FieldType::Json, true, false)];
        let filters = vec![sf_udf(jsonb_exists_udf(), "tags", "k")];
        let sels = build_inverted_index_selections(&filters, &fields);
        assert_eq!(sels.len(), 1);
        assert_eq!(sels[0].kind, InvertedIndexKind::JsonExists);
        assert!(sels[0].has_inverted_index, "indexed 列应标记 has_inverted_index");
    }

    #[test]
    fn json_exists_any_and_all_recognized() {
        let fields = vec![fd("j", FieldType::Json, false, false)];
        let a = sf_udf(jsonb_exists_any_udf(), "j", "['k1','k2']");
        let all = sf_udf(jsonb_exists_all_udf(), "j", "['k1','k2']");
        let sels = build_inverted_index_selections(&[a, all], &fields);
        assert_eq!(sels.len(), 2);
        assert_eq!(sels[0].kind, InvertedIndexKind::JsonExistsAny);
        assert_eq!(sels[1].kind, InvertedIndexKind::JsonExistsAll);
    }

    #[test]
    fn array_column_overlap_selected() {
        // 数组 && / @> 改写后同样落在 json_contains / jsonb_exists* 族（见 df_jsonop）。
        let fields = vec![fd(
            "arr",
            FieldType::Array {
                element_type: Box::new(FieldType::String),
                length: None,
            },
            false,
            false,
        )];
        let filters = vec![sf_udf(json_contains_udf(), "arr", "['x']")];
        let sels = build_inverted_index_selections(&filters, &fields);
        assert_eq!(sels.len(), 1);
        assert_eq!(sels[0].kind, InvertedIndexKind::JsonContains);
    }

    #[test]
    fn non_json_column_not_selected() {
        let fields = vec![fd("name", FieldType::String, false, false)];
        let filters = vec![sf_udf(json_contains_udf(), "name", "x")];
        let sels = build_inverted_index_selections(&filters, &fields);
        assert!(
            sels.is_empty(),
            "非 JSON/数组且无索引列不应被识别为倒排选择"
        );
    }

    #[test]
    fn and_conjuncts_flattened() {
        let fields = vec![
            fd("j", FieldType::Json, false, false),
            fd("k", FieldType::Json, false, false),
        ];
        let jf = sf_udf(json_contains_udf(), "j", "{\"a\":1}");
        let kf = sf_udf(jsonb_exists_udf(), "k", "x");
        let and = Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr {
            left: Box::new(jf),
            op: Operator::And,
            right: Box::new(kf),
        });
        let sels = build_inverted_index_selections(&[and], &fields);
        assert_eq!(sels.len(), 2, "AND 合取应扁平化为两个独立选择");
    }

    #[test]
    fn zone_map_column_selected() {
        // ZoneMap 列上的包含谓词也走索引选择（审计 §七 C-2：ZoneMap/倒排皆接入）。
        let fields = vec![fd("doc", FieldType::Json, false, true)];
        let filters = vec![sf_udf(jsonb_exists_udf(), "doc", "k")];
        let sels = build_inverted_index_selections(&filters, &fields);
        assert_eq!(sels.len(), 1);
        assert!(!sels[0].has_inverted_index);
    }

    // ── C-2：InvertedIndexSelection → GinProbe 转换（探测键规范化） ──

    use pks_common::storage_backend::GinProbe;

    #[test]
    fn gin_probe_exists_single_key() {
        let fields = vec![fd("j", FieldType::Json, false, false)];
        let filters = vec![sf_udf(jsonb_exists_udf(), "j", "k")];
        let sels = build_inverted_index_selections(&filters, &fields);
        let probes = gin_probes_from_selections(&sels);
        assert_eq!(probes.len(), 1);
        assert_eq!(probes[0].column, "j");
        assert_eq!(probes[0].keys, vec!["k".to_string()]);
        assert!(probes[0].all);
    }

    #[test]
    fn gin_probe_exists_any_json_array() {
        let fields = vec![fd("j", FieldType::Json, false, false)];
        let filters = vec![sf_udf(jsonb_exists_any_udf(), "j", "[\"k1\",\"k2\"]")];
        let sels = build_inverted_index_selections(&filters, &fields);
        let probes = gin_probes_from_selections(&sels);
        assert_eq!(probes.len(), 1);
        assert_eq!(probes[0].keys, vec!["k1".to_string(), "k2".to_string()]);
        assert!(!probes[0].all, "?| 应为并集语义");
    }

    #[test]
    fn gin_probe_exists_all_pg_text_array() {
        let fields = vec![fd("j", FieldType::Json, false, false)];
        let filters = vec![sf_udf(jsonb_exists_all_udf(), "j", "{\"k1\",\"k2\"}")];
        let sels = build_inverted_index_selections(&filters, &fields);
        let probes = gin_probes_from_selections(&sels);
        assert_eq!(probes.len(), 1);
        assert_eq!(probes[0].keys, vec!["k1".to_string(), "k2".to_string()]);
        assert!(probes[0].all, "?& 应为交集语义");
    }

    #[test]
    fn gin_probe_contains_object_top_keys() {
        let fields = vec![fd("j", FieldType::Json, false, false)];
        let filters = vec![sf_udf(json_contains_udf(), "j", "{\"a\":1,\"b\":{\"c\":2}}")];
        let sels = build_inverted_index_selections(&filters, &fields);
        let probes = gin_probes_from_selections(&sels);
        assert_eq!(probes.len(), 1);
        assert_eq!(
            probes[0].keys,
            vec!["a".to_string(), "b".to_string()],
            "@> 对象探测 = top-level 键全命中"
        );
        assert!(probes[0].all);
    }

    #[test]
    fn gin_probe_contains_array_scalar_elements() {
        let fields = vec![fd("arr", FieldType::Json, false, false)];
        // 数组探测全标量元素：数值走 f64 域规范串（25 与 25.0 同键）
        let filters = vec![sf_udf(json_contains_udf(), "arr", "[25,\"k\"]")];
        let sels = build_inverted_index_selections(&filters, &fields);
        let probes = gin_probes_from_selections(&sels);
        assert_eq!(probes.len(), 1);
        assert_eq!(probes[0].keys, vec!["25".to_string(), "k".to_string()]);
    }

    #[test]
    fn gin_probe_unparseable_dropped() {
        let fields = vec![fd("j", FieldType::Json, false, false)];
        // 探测文本既非 JSON 数组也非 PG text-array → 弃用（FilterExec 兜底）
        let filters = vec![sf_udf(jsonb_exists_any_udf(), "j", "not-a-key-list")];
        let sels = build_inverted_index_selections(&filters, &fields);
        assert_eq!(sels.len(), 1, "识别层仍识别（EXPLAIN 可见）");
        assert!(
            gin_probes_from_selections(&sels).is_empty(),
            "无法解析的探测不产 GinProbe（不剪不漏）"
        );
    }
}

