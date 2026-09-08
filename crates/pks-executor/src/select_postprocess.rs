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
        if !req.order_by.is_empty() {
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
        rows.iter()
            .map(|row| row_to_map(row, field_list, security))
            .collect()
    }

    /// Apply security policy only (scan_projected already handled projection)
    pub(super) fn apply_security_filter(
        &self,
        rows: Vec<Row>,
        security: &FieldSecurity,
    ) -> Vec<HashMap<String, Value>> {
        if security.is_empty() {
            rows.iter()
                .map(|row| {
                    row.iter()
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect()
                })
                .collect()
        } else {
            rows.iter()
                .map(|row| row_to_map(row, None, security))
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
        row_to_map(row, field_list, security)
    }
}

/// Row to Map helper (projection + hidden filter + sensitive mask)
pub(super) fn row_to_map(
    row: &Row,
    field_list: Option<&Vec<String>>,
    security: &FieldSecurity,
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
            let json_val = v.to_json_value();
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
}
