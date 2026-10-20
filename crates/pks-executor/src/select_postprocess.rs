use super::DsqpExecutor;
/// 查询后处理模块 - 排序、分页、投影、安全过滤
///
/// 从 select.rs 拆分，保持单文件 ≤300 行
use super::field_security::FieldSecurity;
use crate::error::PksResult;
use crate::executor::uid::UID_FIELD;
use crate::protocol::{DsqpRequest, SortDirection};
use crate::storage::pks_backend::{CompactValue, Row};
use serde_json::Value;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 对扫描结果按指定字段排序（A70: 支持多字段排序 + NULLS FIRST/LAST）
    pub(super) fn apply_sorting(
        &self,
        mut rows: Vec<Row>,
        req: &DsqpRequest,
    ) -> PksResult<Vec<Row>> {
        if !req.order_by.is_empty() && !rows_already_sorted(&rows, &req.order_by) {
            let orders = &req.order_by;
            rows.sort_by(|a, b| {
                for order in orders {
                    let val_a = a.get(&order.field);
                    let val_b = b.get(&order.field);
                    let desc = order.direction == SortDirection::Desc;
                    // 🔴 DuckDB topn 语料实锤（2026-09-08）：此前忽略 nulls_first，
                    // 硬编码 nulls last。显式 NULLS FIRST/LAST 位次是绝对位次，
                    // 不随 DESC reverse 翻转（SQL 标准语义）——只有值比较随方向。
                    let cmp =
                        compact_value_opt_cmp_with_nulls(val_a, val_b, order.nulls_first, desc);
                    if cmp != std::cmp::Ordering::Equal {
                        return cmp;
                    }
                }
                std::cmp::Ordering::Equal
            });
        }
        Ok(rows)
    }

    /// Projection: keep only requested fields, apply hidden/sensitive policy
    pub(super) fn apply_projection(
        &self,
        rows: Vec<Row>,
        req: &DsqpRequest,
        security: &FieldSecurity,
    ) -> Vec<HashMap<String, Value>> {
        let field_list = req.fields.get(&req.table).filter(|f| !f.is_empty());
        let ts_cols = self.timestamp_columns(&req.table);
        rows.iter()
            .map(|row| row_to_map(row, field_list, security, ts_cols.as_ref()))
            .collect()
    }

    /// Apply security policy only (scan_projected already handled projection)
    pub(super) fn apply_security_filter(
        &self,
        rows: Vec<Row>,
        req: &DsqpRequest,
        security: &FieldSecurity,
    ) -> Vec<HashMap<String, Value>> {
        let ts_cols = self.timestamp_columns(&req.table);
        if security.is_empty() {
            rows.iter()
                .map(|row| {
                    // 与 row_to_map 同款哨兵渲染（security 空时此内联路径
                    // 原本直出 to_json_value——plan64 时钟三刀补齐）
                    row.iter()
                        .map(|(k, v)| {
                            let j = render_ts_sentinel(k, v, ts_cols.as_ref());
                            (k.to_string(), j)
                        })
                        .collect()
                })
                .collect()
        } else {
            rows.iter()
                .map(|row| row_to_map(row, None, security, ts_cols.as_ref()))
                .collect()
        }
    }

    /// Convert single row to JSON Map (for PK short-circuit)
    pub(super) fn row_to_json(
        &self,
        row: &Row,
        req: &DsqpRequest,
        security: &FieldSecurity,
    ) -> HashMap<String, Value> {
        let field_list = req.fields.get(&req.table).filter(|f| !f.is_empty());
        let ts_cols = self.timestamp_columns(&req.table);
        row_to_map(row, field_list, security, ts_cols.as_ref())
    }

    /// plan64 时钟三刀：表内 Timestamp 列名集合（±infinity 哨兵渲染判别用）。
    /// None = 表无 Timestamp 列（零开销直通）。
    fn timestamp_columns(&self, table: &str) -> Option<std::collections::HashSet<String>> {
        self.get_entity(table).map(|e| {
            e.fields
                .iter()
                .filter(|f| f.field_type == crate::entity::field::FieldType::Timestamp)
                .map(|f| f.name.clone())
                .collect()
        })
    }

    /// P0-X2：为 `on_result` 列安全钩子构建 输出列 -> 源列（base column）映射。
    ///
    /// 列安全策略按源列注册（`allow_role(table, "salary", ..)`），结果行按输出列名
    /// 索引。`SELECT salary` 输出键=源列 `salary`，恒等映射即可让源列策略生效；
    /// `SELECT *` 无 fields → 返回 None（退化为按输出列名查，向后兼容）。
    ///
    /// 别名投影（`salary AS x`）的源列解析依赖上游 SQL 计划给出的
    /// `输出列->源列` 关系；当 `req.fields` 携带源列名时本函数自然覆盖，携带
    /// 别名名时由 `ColumnSecurity::filter_row` 的 `output_key_of` 回退到输出列名
    /// （与旧行为一致，避免误把无关输出列当源列）。
    pub(super) fn column_source_map(
        &self,
        req: &DsqpRequest,
    ) -> Option<HashMap<String, String>> {
        let fields = req.fields.get(&req.table).filter(|f| !f.is_empty())?;
        let base_cols: Vec<String> = self
            .get_entity(&req.table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
            .unwrap_or_default();
        let mut map = HashMap::new();
        for f in fields {
            // 仅对真实基列做恒等映射；非基列（别名/表达式输出）不强行映射，
            // 留给上游计划层或更精确的映射（避免把无关输出列误认为源列）。
            if base_cols.iter().any(|c| c == f) {
                map.insert(f.clone(), f.clone());
            }
        }
        if map.is_empty() {
            None
        } else {
            Some(map)
        }
    }
}

/// Timestamp 列 ±infinity 哨兵 → PG 文本（plan64 时钟三刀；正常 µs 时间戳
/// 到不了 i64 端点，零误伤）。非 Timestamp 列恒直通。
fn render_ts_sentinel(
    k: &str,
    v: &CompactValue,
    ts_cols: Option<&std::collections::HashSet<String>>,
) -> Value {
    if let Some(cols) = ts_cols
        && cols.contains(k)
    {
        match v {
            CompactValue::I64(i64::MAX) => return Value::String("infinity".into()),
            CompactValue::I64(i64::MIN) => return Value::String("-infinity".into()),
            _ => {}
        }
    }
    v.to_json_value()
}

/// Row to Map helper (projection + hidden filter + sensitive mask)
pub(super) fn row_to_map(
    row: &Row,
    field_list: Option<&Vec<String>>,
    security: &FieldSecurity,
    ts_cols: Option<&std::collections::HashSet<String>>,
) -> HashMap<String, Value> {
    row.iter()
        .filter(|(k, _)| {
            // SELECT *（field_list=None）不暴露内部主键列 _pks_uid：
            // 它是 PKS 行身份实现细节，SQL 语义上不属于用户 schema
            // （SQLite SLT 语料 SELECT * 期望不含主键列，实测多列致
            // hash 值数不符 324 vs 243，select4.test/slt_good_* 全量命中）。
            // 显式投影 _pks_uid（field_list 含它）时仍可读——管理面/回填
            // 场景依赖。
            if *k == UID_FIELD && field_list.is_none() {
                return false;
            }
            if let Some(fl) = field_list
                && !fl.iter().any(|f| f.as_str() == *k)
            {
                return false;
            }
            true
        })
        .filter_map(|(k, v): (&str, &CompactValue)| {
            // plan64 时钟三刀：Timestamp 列 ±infinity 哨兵渲染（见 render_ts_sentinel）
            let json_val = render_ts_sentinel(k, v, ts_cols);
            security
                .apply(k, &json_val)
                .map(|secured| (k.to_string(), secured))
        })
        // D6：嵌套字段投影——field_list 中的点号项（如 address.city，MCP
        // 层按主表 Json 字段判别后保留整串）在顶层行值上逐段取值，以
        // 末段名输出（spec §四：schema 的 object 类型 = 嵌套字段语义）。
        .chain(nested_projections(row, field_list, security))
        .collect()
}

/// 解析 field_list 中的点号路径项，在行值上逐段求值。
fn nested_projections(
    row: &Row,
    field_list: Option<&Vec<String>>,
    security: &FieldSecurity,
) -> Vec<(String, Value)> {
    let Some(fl) = field_list else {
        return Vec::new();
    };
    fl.iter()
        .filter(|f| f.contains('.'))
        .filter_map(|path| {
            let first = path.split('.').next()?;
            let root_cv = row.iter().find(|(k, _)| *k == first)?.1;
            let mut val = root_cv.to_json_value();
            let mut last = first.to_string();
            for seg in path.split('.').skip(1) {
                last = seg.to_string();
                val = val.get(seg)?.clone();
            }
            security.apply(&last, &val).map(|secured| (last, secured))
        })
        .collect()
}

/// 比较两个可选 CompactValue 的大小
/// None < Some(_)，同类型按值比较，不同类型按类型判别式排序
pub(super) fn compact_value_opt_cmp(
    a: Option<&CompactValue>,
    b: Option<&CompactValue>,
) -> std::cmp::Ordering {
    // 兼容入口：默认（nulls_first=None, asc）下与历史行为完全一致
    compact_value_opt_cmp_with_nulls(a, b, None, false)
}

/// 同 [`compact_value_opt_cmp`]，但支持 SQL `NULLS FIRST/LAST` 语义：
/// - `nulls_first = None`：引擎默认 nulls last（历史行为，向后兼容）
/// - `nulls_first = Some(true)`：NULL 排最前（含 CompactValue::Null 与缺失字段）
/// - `nulls_first = Some(false)`：NULL 排最后
/// `desc` 参数表示"倒序"，用于值比较时 reverse，但 NULL 位次是**绝对**的（SQL 标准）：
/// DESC NULLS FIRST 意味着 NULL 永远在最前，不因倒序而变成最后。
pub(super) fn compact_value_opt_cmp_with_nulls(
    a: Option<&CompactValue>,
    b: Option<&CompactValue>,
    nulls_first: Option<bool>,
    desc: bool,
) -> std::cmp::Ordering {
    let is_null = |v: Option<&CompactValue>| v.is_none_or(|c| matches!(c, CompactValue::Null));
    match (is_null(a), is_null(b)) {
        (true, false) => match nulls_first {
            Some(true) => std::cmp::Ordering::Less,  // NULL 永远在最前
            Some(false) => std::cmp::Ordering::Greater, // NULL 永远在最后
            None => {
                // 历史行为：字段缺失排末尾，等价于 nulls last
                if desc {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                }
            }
        },
        (false, true) => match nulls_first {
            Some(true) => std::cmp::Ordering::Greater,
            Some(false) => std::cmp::Ordering::Less,
            None => {
                if desc {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Less
                }
            }
        },
        // 双 NULL 或双非 NULL → 原比较器（类型内序）+ desc reverse
        _ => {
            let inner = compact_value_opt_cmp_inner(a, b);
            if desc {
                inner.reverse()
            } else {
                inner
            }
        }
    }
}

/// 已序检测（索引有序性消费，Phase 2 收尾 2026-10-06）：用与 [`Self::apply_sorting`]
/// **完全相同的多键比较器**逐邻对检查，全序列非降序 = 已按本次 ORDER BY 排好。
///
/// 动机：`probe_range` 的行来自 BTreeMap 范围迭代 + `storage.get` 保序点查，
/// 出口天然按索引前缀列有序——ORDER BY (前缀列..., 范围列) 的查询整段已序。
/// 与「推断行来源 + 传递标志」的方案相比，事后检测不侵入任何接口，且对
/// 一切已序来源（含巧合有序的全扫）通用；不满足时退回原 sort_by（sort_by
/// 是稳定排序，对已序输入无副作用）。
///
/// 判定用同一比较器而非按值重算序，保证「跳过排序」与「执行排序」的结果
/// 在任何值域（含 NULL/混型）下逐字节一致——比较器自身就是排序语义的单一
/// 事实来源。
fn rows_already_sorted(rows: &[Row], orders: &[crate::protocol::OrderBy]) -> bool {
    if rows.len() < 2 {
        return true;
    }
    for w in rows.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        for order in orders {
            let cmp = compact_value_opt_cmp_with_nulls(
                a.get(&order.field),
                b.get(&order.field),
                order.nulls_first,
                order.direction == SortDirection::Desc,
            );
            if cmp == std::cmp::Ordering::Greater {
                return false; // 存在逆序邻对 → 需要排序
            }
            if cmp == std::cmp::Ordering::Less {
                break; // 本键已分出先后，后续键无需比较
            }
            // Equal → 继续比较次级键
        }
    }
    true
}

/// 原值级比较（无 null 位次语义）
fn compact_value_opt_cmp_inner(
    a: Option<&CompactValue>,
    b: Option<&CompactValue>,
) -> std::cmp::Ordering {
    match (a, b) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (Some(_), None) => std::cmp::Ordering::Greater,
        (Some(va), Some(vb)) => match (va, vb) {
            (CompactValue::Null, CompactValue::Null) => std::cmp::Ordering::Equal,
            (CompactValue::Bool(a), CompactValue::Bool(b)) => a.cmp(b),
            (CompactValue::I64(a), CompactValue::I64(b)) => a.cmp(b),
            (CompactValue::U64(a), CompactValue::U64(b)) => a.cmp(b),
            (CompactValue::F64(a), CompactValue::F64(b)) => {
                a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
            }
            (CompactValue::SmallStr(a), CompactValue::SmallStr(b)) => a.as_str().cmp(b.as_str()),
            (CompactValue::SmallStr(a), CompactValue::String(b)) => a.as_str().cmp(b.as_str()),
            (CompactValue::String(a), CompactValue::SmallStr(b)) => a.as_str().cmp(b.as_str()),
            (CompactValue::String(a), CompactValue::String(b)) => a.cmp(b),
            // plan28：定点数数值序（i128 精确，不走 as_f64）。跨 scale 比较先
            // 归一到较小 scale（rescale 可能溢出返回 None 时回退 as_f64）。
            (CompactValue::Decimal128(a, sa), CompactValue::Decimal128(b, sb)) => {
                let target = (*sa).min(*sb);
                match (
                    crate::storage::pks_backend::decimal::rescale_i128(*a, *sa, target),
                    crate::storage::pks_backend::decimal::rescale_i128(*b, *sb, target),
                ) {
                    (Some(ra), Some(rb)) => ra.cmp(&rb),
                    _ => va
                        .as_f64()
                        .zip(vb.as_f64())
                        .and_then(|(x, y)| x.partial_cmp(&y))
                        .unwrap_or(std::cmp::Ordering::Equal),
                }
            }
            // Decimal vs 数值：as_f64（Decimal 侧 scale 感知）。
            // Null 无 as_f64——按 Null 排最后处理（与外层 None/Null 语义一致），
            // 不能落入 Equal（会让 Null 与任何 Decimal 并列）。
            (CompactValue::Decimal128(_, _), _) | (_, CompactValue::Decimal128(_, _)) => {
                match (va.as_f64(), vb.as_f64()) {
                    (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                }
            }
            // 真_bug #7（2026-09-09）：list 排序曾落 fallback 的 format!("{:?}")
            // 字典序——[100] 排在 [2] 前（首字符 '1'<'2'）。DuckDB/PG 语义是元素级
            // 递归比较：逐元素按数值/字符串序，前缀相等则短者小，null 参与变体序。
            (CompactValue::Json(ja), CompactValue::Json(jb)) => json_value_semantic_cmp(ja, jb),
            _ => {
                let fa = va.as_f64();
                let fb = vb.as_f64();
                match (fa, fb) {
                    (Some(a), Some(b)) => a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal),
                    _ => format!("{:?}", va).cmp(&format!("{:?}", vb)),
                }
            }
        },
    }
}

/// serde_json::Value 的语义比较（真_bug #7：list 列排序）。
/// - 数值：total_cmp 数值序（含 int/float 混布）
/// - 字符串：字典序
/// - 数组：元素级递归比较（DuckDB/PG 语义），前缀相等则短者小
/// - null 元素：**当最大值**（PG 数组比较语义："nulls are compared as larger
///   than any non-null value"；DuckDB 同——语料实证：`[NULL]` 在 ASC 排
///   `[999]` 之后、DESC 排最前）。注意与外层裸 NULL 的位次（由 SQL
///   NULLS FIRST/LAST 子句控制，见 compact_value_opt_cmp_with_nulls）
///   是两层不同语义：内层 null 元素固定当最大，外层 null 行位次可指定。
/// - 其他/类型不匹配：canonical 字符串兜底（保持全序）
pub(super) fn json_value_semantic_cmp(a: &Value, b: &Value) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Null, _) => Ordering::Greater,
        (_, Value::Null) => Ordering::Less,
        (Value::Number(na), Value::Number(nb)) => {
            // i64/u64/f64 混布先对齐到 i64，超界再落 f64 total_cmp
            match (na.as_i64(), nb.as_i64()) {
                (Some(x), Some(y)) => x.cmp(&y),
                _ => na
                    .as_f64()
                    .and_then(|x| nb.as_f64().map(|y| x.total_cmp(&y)))
                    .unwrap_or(Ordering::Equal),
            }
        }
        (Value::String(sa), Value::String(sb)) => sa.cmp(sb),
        (Value::Array(xa), Value::Array(xb)) => {
            for (ea, eb) in xa.iter().zip(xb.iter()) {
                let cmp = json_value_semantic_cmp(ea, eb);
                if cmp != Ordering::Equal {
                    return cmp;
                }
            }
            xa.len().cmp(&xb.len())
        }
        (Value::Bool(ba), Value::Bool(bb)) => ba.cmp(bb),
        _ => a.to_string().cmp(&b.to_string()),
    }
}

// 注：serde_json::Value → ColumnValue 的转换已统一到
// pax_backend/utils/type_convert.rs::json_to_column_value，本文件不再保留重复实现。

#[cfg(test)]
mod decimal_order_tests {
    use super::compact_value_opt_cmp;
    use crate::storage::pks_backend::CompactValue;
    use std::cmp::Ordering;

    /// plan28：Decimal128 数值序（字典序会让 "9.99" > "10.00"）。
    #[test]
    fn decimal_numeric_order_not_lexicographic() {
        let a = CompactValue::Decimal128(999, 2); // 9.99
        let b = CompactValue::Decimal128(1000, 2); // 10.00
        assert_eq!(compact_value_opt_cmp(Some(&a), Some(&b)), Ordering::Less);
        assert_eq!(compact_value_opt_cmp(Some(&b), Some(&a)), Ordering::Greater);
    }

    /// 跨 scale 比较先归一（9.99@2 == 9.990@3）。
    #[test]
    fn decimal_cross_scale_equal() {
        let a = CompactValue::Decimal128(999, 2);
        let b = CompactValue::Decimal128(9990, 3);
        assert_eq!(compact_value_opt_cmp(Some(&a), Some(&b)), Ordering::Equal);
    }

    /// 负数排序（符号语义，字符串形态会翻车）。
    #[test]
    fn decimal_negative_ordering() {
        let neg = CompactValue::Decimal128(-1, 2); // -0.01
        let pos = CompactValue::Decimal128(1, 2); // 0.01
        let n = CompactValue::Null;
        assert_eq!(compact_value_opt_cmp(Some(&neg), Some(&pos)), Ordering::Less);
        // Null 排最后（与既有 None/Null 语义一致）
        assert_eq!(compact_value_opt_cmp(Some(&neg), Some(&n)), Ordering::Less);
    }

    /// Decimal vs I64 混合（as_f64 通道，Decimal 侧 scale 感知）。
    #[test]
    fn decimal_vs_i64_mixed() {
        let d = CompactValue::Decimal128(1000, 2); // 10.00
        let i = CompactValue::I64(9);
        assert_eq!(compact_value_opt_cmp(Some(&d), Some(&i)), Ordering::Greater);
    }

    // ── 真_bug #7 回归测试（list 排序）────
    use serde_json::json;

    /// [100] > [2]（元素级数值比较，非字典序 "1"<"2"）。
    #[test]
    fn list_numeric_element_ordering() {
        let a = CompactValue::Json(json!([100]));
        let b = CompactValue::Json(json!([2]));
        assert_eq!(compact_value_opt_cmp(Some(&a), Some(&b)), Ordering::Greater);
        assert_eq!(compact_value_opt_cmp(Some(&b), Some(&a)), Ordering::Less);
    }

    /// 前缀相等时短数组更小（[1,2] < [1,2,3]）。
    #[test]
    fn list_prefix_shorter_is_less() {
        let a = CompactValue::Json(json!([1, 2]));
        let b = CompactValue::Json(json!([1, 2, 3]));
        assert_eq!(compact_value_opt_cmp(Some(&a), Some(&b)), Ordering::Less);
    }

    /// [1, 100] > [1, 2]（首元素相等时比第二元素）。
    #[test]
    fn list_second_element_comparison() {
        let a = CompactValue::Json(json!([1, 100]));
        let b = CompactValue::Json(json!([1, 2]));
        assert_eq!(compact_value_opt_cmp(Some(&a), Some(&b)), Ordering::Greater);
    }

    /// 嵌套数组 [[1]] < [[1,2]]（递归比较）。
    #[test]
    fn list_nested_comparison() {
        let a = CompactValue::Json(json!([[1]]));
        let b = CompactValue::Json(json!([[1, 2]]));
        assert_eq!(compact_value_opt_cmp(Some(&a), Some(&b)), Ordering::Less);
    }

    /// null 元素参与比较：null 当最大（PG/DuckDB 数组比较语义，
    /// 语料实证 `[NULL]` ASC 排 [999] 后、DESC 排最前）。
    #[test]
    fn list_null_element_ordering() {
        let a = CompactValue::Json(json!([null]));
        let b = CompactValue::Json(json!([1]));
        assert_eq!(compact_value_opt_cmp(Some(&a), Some(&b)), Ordering::Greater);
        // ASC 全序：[0] < [1] < [999] < [NULL]
        let c = CompactValue::Json(json!([999]));
        assert_eq!(compact_value_opt_cmp(Some(&c), Some(&a)), Ordering::Less);
    }
}

/// 已序检测（索引有序性消费）单元测试：跳过排序的语义等价性矩阵。
#[cfg(test)]
mod rows_already_sorted_tests {
    use super::rows_already_sorted;
    use crate::protocol::{OrderBy, SortDirection};
    use crate::storage::pks_backend::{CompactValue, Row};
    use std::sync::Arc;

    fn row(key: i64, vals: &[(&str, CompactValue)]) -> Row {
        Row {
            key,
            field_names: Arc::new(vals.iter().map(|(k, _)| k.to_string()).collect()),
            values: vals.iter().map(|(_, v)| v.clone()).collect(),
            system_values: Default::default(),
        }
    }

    fn order(field: &str, desc: bool, nulls_first: Option<bool>) -> OrderBy {
        OrderBy {
            field: field.into(),
            direction: if desc {
                SortDirection::Desc
            } else {
                SortDirection::Asc
            },
            nulls_first,
        }
    }

    /// ASC 已序 → true（probe_range 出口的天然形态）。
    #[test]
    fn asc_sorted_rows_detected() {
        let rows = vec![
            row(1, &[("ts", CompactValue::I64(2))]),
            row(2, &[("ts", CompactValue::I64(5))]),
            row(3, &[("ts", CompactValue::I64(9))]),
        ];
        assert!(rows_already_sorted(&rows, &[order("ts", false, None)]));
    }

    /// 存在逆序邻对 → false（需排序）。
    #[test]
    fn unsorted_rows_rejected() {
        let rows = vec![
            row(1, &[("ts", CompactValue::I64(5))]),
            row(2, &[("ts", CompactValue::I64(2))]),
        ];
        assert!(!rows_already_sorted(&rows, &[order("ts", false, None)]));
    }

    /// DESC 已序 → true；同一序列按 ASC 判 → false（方向参与判定）。
    #[test]
    fn desc_sorted_detected_and_asc_mismatch() {
        let rows = vec![
            row(1, &[("ts", CompactValue::I64(9))]),
            row(2, &[("ts", CompactValue::I64(5))]),
            row(3, &[("ts", CompactValue::I64(2))]),
        ];
        assert!(rows_already_sorted(&rows, &[order("ts", true, None)]));
        assert!(!rows_already_sorted(&rows, &[order("ts", false, None)]));
    }

    /// 多键：首键相等时次键决胜（复合索引前缀 + 范围列的典型形态）。
    #[test]
    fn multi_key_tiebreak() {
        let rows = vec![
            row(1, &[("status", CompactValue::I64(1)), ("ts", CompactValue::I64(2))]),
            row(2, &[("status", CompactValue::I64(1)), ("ts", CompactValue::I64(7))]),
            row(3, &[("status", CompactValue::I64(2)), ("ts", CompactValue::I64(1))]),
        ];
        let orders = [order("status", false, None), order("ts", false, None)];
        assert!(rows_already_sorted(&rows, &orders));
        // 次键逆序 → false
        let bad = vec![
            row(1, &[("status", CompactValue::I64(1)), ("ts", CompactValue::I64(7))]),
            row(2, &[("status", CompactValue::I64(1)), ("ts", CompactValue::I64(2))]),
        ];
        assert!(!rows_already_sorted(&bad, &orders));
    }

    /// NULL 位次参与判定（DuckDB 语料同款语义：显式 NULLS FIRST/LAST 是绝对位次）。
    #[test]
    fn nulls_position_participates() {
        let rows = vec![
            row(1, &[("ts", CompactValue::Null)]),
            row(2, &[("ts", CompactValue::I64(5))]),
        ];
        // 默认（nulls last）：NULL 在前 = 逆序 → false
        assert!(!rows_already_sorted(&rows, &[order("ts", false, None)]));
        // NULLS FIRST：NULL 在前 = 正序 → true
        assert!(rows_already_sorted(&rows, &[order("ts", false, Some(true))]));
    }

    /// 空/单行平凡已序；排序键列缺失（值 None）按比较器语义判定。
    #[test]
    fn trivial_and_missing_column() {
        let empty: Vec<Row> = vec![];
        assert!(rows_already_sorted(&empty, &[order("ts", false, None)]));
        let single = vec![row(1, &[("ts", CompactValue::I64(1))])];
        assert!(rows_already_sorted(&single, &[order("ts", false, None)]));
        // 两行都缺列：None == None → Equal → 已序（与 sort_by 排序结果一致：
        // 稳定排序对全 Equal 输入不变）
        let missing = vec![row(1, &[]), row(2, &[])];
        assert!(rows_already_sorted(&missing, &[order("ts", false, None)]));
    }

    /// 跨类型值（I64 vs String）：与 sort_by 同比较器的全序语义——只要比较器
    /// 能给出非 Greater 判定即视为已序，这里锁「混型不 panic 且判定确定」。
    #[test]
    fn mixed_types_no_panic() {
        let rows = vec![
            row(1, &[("v", CompactValue::I64(1))]),
            row(2, &[("v", CompactValue::String("a".into()))]),
        ];
        let _ = rows_already_sorted(&rows, &[order("v", false, None)]);
    }
}
