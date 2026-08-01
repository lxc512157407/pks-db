/// 行过滤和过滤操作求值
use crate::protocol::{FilterOp, parse_filter};
use crate::storage::pks_backend::types::{CompactValue, Row};
use regex::Regex as RegexCompiled;
use serde_json::Value;
use std::collections::HashMap;

/// Evaluate a single filter op against a CompactValue.
pub fn eval_filter_op(v: &CompactValue, op: &FilterOp) -> bool {
    match op {
        FilterOp::Eq(ev) => v.eq_json(ev),
        FilterOp::Ne(ev) => !v.eq_json(ev),
        FilterOp::Gt(n) => v.as_f64().is_some_and(|f| f > *n),
        FilterOp::Gte(n) => v.as_f64().is_some_and(|f| f >= *n),
        FilterOp::Lt(n) => v.as_f64().is_some_and(|f| f < *n),
        FilterOp::Lte(n) => v.as_f64().is_some_and(|f| f <= *n),
        FilterOp::In(arr) => arr.iter().any(|av| v.eq_json(av)),
        FilterOp::Nin(arr) => !arr.iter().any(|av| v.eq_json(av)),
        FilterOp::Like(pattern) => v.as_str().is_some_and(|s| wildcard_match(s, pattern)),
        FilterOp::NotLike(pattern) => v.as_str().is_none_or(|s| !wildcard_match(s, pattern)),
        FilterOp::IsNull(is_null) => {
            if *is_null {
                v.is_null()
            } else {
                !v.is_null()
            }
        }
        FilterOp::Exists(exists) => {
            if *exists {
                true
            } else {
                v.is_null()
            }
        }
        FilterOp::Regex(pattern) => v
            .as_str()
            .is_some_and(|s| regex::Regex::new(pattern).is_ok_and(|re| re.is_match(s))),
        FilterOp::Between(lo, hi) => v.as_f64().is_some_and(|n| n >= *lo && n <= *hi),
        FilterOp::Contains(substr) => v.as_str().is_some_and(|s| s.contains(substr.as_str())),
        FilterOp::Nor(_) => false,
        FilterOp::Type(type_name) => match type_name.as_str() {
            "string" => v.as_str().is_some(),
            "number" => v.as_f64().is_some(),
            "bool" => matches!(v, CompactValue::Bool(_)),
            "array" => false,
            "null" => v.is_null(),
            _ => false,
        },
        FilterOp::All(arr) => match v {
            CompactValue::Json(Value::Array(vals)) => arr.iter().all(|required| {
                vals.iter()
                    .any(|item| CompactValue::from_json_value(item.clone()).eq_json(required))
            }),
            _ => false,
        },
        FilterOp::Size(n) => match v {
            CompactValue::Json(Value::Array(vals)) => vals.len() == *n,
            _ => false,
        },
        FilterOp::Not(_) | FilterOp::Or(_) | FilterOp::And(_) => false,
        // v5.0: 空间谓词
        FilterOp::Within(xmin, ymin, xmax, ymax) => {
            eval_spatial_within(v, *xmin, *ymin, *xmax, *ymax)
        }
        FilterOp::Intersects(xmin, ymin, xmax, ymax) => {
            eval_spatial_intersects(v, *xmin, *ymin, *xmax, *ymax)
        }
        // Near 是 KNN 查询，需要索引支持，行级求值无意义
        FilterOp::Near(_, _, _) => false,
    }
}

// ── v5.0: 空间谓词求值 ──────────────────────────────────────────

/// 从 CompactValue 提取 Point [x, y] 或 Rect [xmin, ymin, xmax, ymax]。
/// CompactValue 中空间数据以 Json(Value::Array) 形式存储。
fn extract_coords(v: &CompactValue) -> Option<Vec<f64>> {
    match v {
        CompactValue::Json(Value::Array(arr)) => {
            arr.iter().map(|x| x.as_f64()).collect()
        }
        _ => None,
    }
}

/// Within 求值：几何体 MBR 完全落在 bbox (xmin,ymin,xmax,ymax) 内。
/// - Point [x,y]：xmin<=x<=xmax && ymin<=y<=ymax
/// - Rect [x0,y0,x1,y1]：x0>=xmin && y0>=ymin && x1<=xmax && y1<=ymax
fn eval_spatial_within(v: &CompactValue, xmin: f64, ymin: f64, xmax: f64, ymax: f64) -> bool {
    let coords = match extract_coords(v) {
        Some(c) => c,
        None => return false,
    };
    match coords.len() {
        2 => coords[0] >= xmin && coords[0] <= xmax && coords[1] >= ymin && coords[1] <= ymax,
        4 => coords[0] >= xmin && coords[1] >= ymin && coords[2] <= xmax && coords[3] <= ymax,
        _ => false,
    }
}

/// Intersects 求值：几何体 MBR 与 bbox 相交（AABB 重叠测试）。
/// 两个 AABB 不相交的条件：一方的 xmax < 另一方 xmin（或 ymax < ymin）。
fn eval_spatial_intersects(v: &CompactValue, xmin: f64, ymin: f64, xmax: f64, ymax: f64) -> bool {
    let coords = match extract_coords(v) {
        Some(c) => c,
        None => return false,
    };
    let (gxmin, gymin, gxmax, gymax) = match coords.len() {
        2 => (coords[0], coords[1], coords[0], coords[1]),
        4 => (coords[0], coords[1], coords[2], coords[3]),
        _ => return false,
    };
    // AABB 相交：两个区间都重叠
    gxmin <= xmax && gxmax >= xmin && gymin <= ymax && gymax >= ymin
}

/// 对组合逻辑操作符（$or/$and/$nor/$not）求值。
///
/// 这些操作符的 filter key 是逻辑关键字（如 "$or"）而非字段名，
/// `row.get(key)` 必然返回 None，因此不能走字段级求值路径，
/// 需直接对子条件（引用 row 内的真实字段）求值。
/// 提取为公共函数以消除 filter_rows 中 4 处重复结构（铁律 22）。
fn eval_logical_op(row: &Row, op: &FilterOp) -> bool {
    match op {
        // $or: 任一条件组全部满足即通过
        FilterOp::Or(groups) => groups.iter().any(|conds| {
            conds
                .iter()
                .all(|(k, c)| row.get(k).is_some_and(|v| eval_filter_op(v, c)))
        }),
        // $and: 所有条件组都必须全部满足
        FilterOp::And(groups) => groups.iter().all(|conds| {
            conds
                .iter()
                .all(|(k, c)| row.get(k).is_some_and(|v| eval_filter_op(v, c)))
        }),
        // $nor: 所有条件组都不满足（任一组全满足则排除该行）
        FilterOp::Nor(groups) => !groups.iter().any(|conds| {
            conds
                .iter()
                .all(|(k, c)| row.get(k).is_some_and(|v| eval_filter_op(v, c)))
        }),
        // $not: 子条件取反（子条件全为真时该操作符返回 false）
        FilterOp::Not(conds) => !conds
            .iter()
            .all(|(k, c)| row.get(k).is_some_and(|v| eval_filter_op(v, c))),
        _ => false,
    }
}

/// 在内存中过滤行数据
pub fn filter_rows(rows: Vec<Row>, filters: &HashMap<String, Value>) -> Vec<Row> {
    if filters.is_empty() {
        return rows;
    }
    let mut regex_cache: HashMap<String, RegexCompiled> = HashMap::new();
    for val in filters.values() {
        if let FilterOp::Regex(ref pattern) = parse_filter("", val)
            && !regex_cache.contains_key(pattern)
            && let Ok(re) = RegexCompiled::new(pattern)
        {
            regex_cache.insert(pattern.clone(), re);
        }
    }
    rows.into_iter()
        .filter(|row| {
            filters.iter().all(|(key, val)| {
                let op = parse_filter(key, val);
                // 组合操作符（$or/$and/$nor/$not）：filter key 是逻辑关键字，
                // 不对应 row 内字段，row.get(key) 必然 None。
                // 必须前置分支直接求值，否则会落入 None 分支被误判为不匹配。
                if matches!(
                    &op,
                    FilterOp::Or(_) | FilterOp::And(_) | FilterOp::Nor(_) | FilterOp::Not(_)
                ) {
                    return eval_logical_op(row, &op);
                }
                match row.get(key) {
                    Some(row_val) => match op {
                        FilterOp::Eq(ref v) => row_val.eq_json(v),
                        FilterOp::Ne(ref v) => !row_val.eq_json(v),
                        FilterOp::Gt(n) => row_val.as_f64().is_some_and(|f| f > n),
                        FilterOp::Gte(n) => row_val.as_f64().is_some_and(|f| f >= n),
                        FilterOp::Lt(n) => row_val.as_f64().is_some_and(|f| f < n),
                        FilterOp::Lte(n) => row_val.as_f64().is_some_and(|f| f <= n),
                        FilterOp::In(ref arr) => arr.iter().any(|v| row_val.eq_json(v)),
                        FilterOp::Nin(ref arr) => !arr.iter().any(|v| row_val.eq_json(v)),
                        FilterOp::Like(ref pattern) => {
                            row_val.as_str().is_some_and(|s| wildcard_match(s, pattern))
                        }
                        FilterOp::NotLike(ref pattern) => {
                            row_val.as_str().is_none_or(|s| !wildcard_match(s, pattern))
                        }
                        FilterOp::IsNull(is_null) => {
                            if is_null {
                                row_val.is_null()
                            } else {
                                !row_val.is_null()
                            }
                        }
                        FilterOp::Exists(exists) => {
                            if exists {
                                true
                            } else {
                                row_val.is_null()
                            }
                        }
                        FilterOp::Regex(ref pattern) => row_val.as_str().is_some_and(|s| {
                            regex_cache.get(pattern).is_some_and(|re| re.is_match(s))
                        }),
                        FilterOp::Between(lo, hi) => {
                            row_val.as_f64().is_some_and(|v| v >= lo && v <= hi)
                        }
                        FilterOp::Contains(ref substr) => row_val
                            .as_str()
                            .is_some_and(|s| s.contains(substr.as_str())),
                        // 组合操作符已在前置 if 分支处理，此处不可达，保留以满足穷尽匹配
                        FilterOp::Not(_)
                        | FilterOp::Or(_)
                        | FilterOp::And(_)
                        | FilterOp::Nor(_) => false,
                        FilterOp::Type(ref type_name) => {
                            eval_filter_op(row_val, &FilterOp::Type(type_name.clone()))
                        }
                        FilterOp::All(ref arr) => {
                            eval_filter_op(row_val, &FilterOp::All(arr.clone()))
                        }
                        FilterOp::Size(n) => eval_filter_op(row_val, &FilterOp::Size(n)),
                        // v5.0: 空间谓词——行级暴力求值（无索引也能工作，只是慢）
                        FilterOp::Within(xmin, ymin, xmax, ymax) => {
                            eval_spatial_within(row_val, xmin, ymin, xmax, ymax)
                        }
                        FilterOp::Intersects(xmin, ymin, xmax, ymax) => {
                            eval_spatial_intersects(row_val, xmin, ymin, xmax, ymax)
                        }
                        // Near 需要索引，行级扫描阶段恒 false
                        FilterOp::Near(_, _, _) => false,
                    },
                    None => matches!(op, FilterOp::IsNull(true)),
                }
            })
        })
        .collect()
}

/// SQL LIKE 模式匹配（通配符 % 和 _）
pub(crate) fn wildcard_match(s: &str, pattern: &str) -> bool {
    wildcard_match_impl(s, pattern, 0)
}

fn wildcard_match_impl(s: &str, pattern: &str, depth: u32) -> bool {
    // P6c: 递归深度限制——恶意 pattern（大量 %）可导致指数递归
    const MAX_DEPTH: u32 = 64;
    if depth > MAX_DEPTH {
        return false;
    }
    if !pattern.contains('%') && !pattern.contains('_') {
        return s == pattern;
    }
    // 收集 s 中每个 UTF-8 字符的起始字节位置，确保 &s[pos..] 切片始终落在合法字符边界。
    // 直接用字节索引 si+=1 会在多字节字符（如中文）中间切片，触发 panic。
    let s_bounds: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
    let s_bytes = s.as_bytes();
    let p_bytes = pattern.as_bytes();

    let mut ci = 0; // 字符维度索引（对应 s_bounds）
    let mut pi = 0; // pattern 字节索引
    while ci < s_bounds.len() && pi < p_bytes.len() {
        let si = s_bounds[ci];
        match p_bytes[pi] {
            b'%' => {
                pi += 1;
                if pi == p_bytes.len() {
                    return true;
                }
                // % 匹配零到多个字符，按字符维度逐个尝试递归
                while ci < s_bounds.len() {
                    if wildcard_match_impl(&s[s_bounds[ci]..], &pattern[pi..], depth + 1) {
                        return true;
                    }
                    ci += 1;
                }
                return false;
            }
            b'_' => {
                // _ 匹配单个字符（不论字节长度）
                ci += 1;
                pi += 1;
            }
            pc => {
                if s_bytes[si] != pc {
                    return false;
                }
                ci += 1;
                pi += 1;
            }
        }
    }
    while pi < p_bytes.len() && p_bytes[pi] == b'%' {
        pi += 1;
    }
    ci == s_bounds.len() && pi == p_bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn within_point_inside_bbox() {
        let pt = CompactValue::Json(json!([5.0, 5.0]));
        assert!(eval_spatial_within(&pt, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn within_point_outside_bbox() {
        let pt = CompactValue::Json(json!([15.0, 5.0]));
        assert!(!eval_spatial_within(&pt, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn within_rect_fully_inside() {
        let rect = CompactValue::Json(json!([2.0, 2.0, 8.0, 8.0]));
        assert!(eval_spatial_within(&rect, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn within_rect_partially_outside() {
        let rect = CompactValue::Json(json!([2.0, 2.0, 12.0, 8.0]));
        assert!(!eval_spatial_within(&rect, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn intersects_overlapping_rects() {
        let rect = CompactValue::Json(json!([5.0, 5.0, 15.0, 15.0]));
        assert!(eval_spatial_intersects(&rect, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn intersects_non_overlapping_rects() {
        let rect = CompactValue::Json(json!([20.0, 20.0, 30.0, 30.0]));
        assert!(!eval_spatial_intersects(&rect, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn intersects_point_on_edge() {
        let pt = CompactValue::Json(json!([10.0, 5.0]));
        // 边界 touching 应算相交
        assert!(eval_spatial_intersects(&pt, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn within_non_spatial_value_returns_false() {
        let val = CompactValue::I64(42);
        assert!(!eval_spatial_within(&val, 0.0, 0.0, 10.0, 10.0));
    }

    #[test]
    fn near_always_false_at_row_level() {
        let pt = CompactValue::Json(json!([5.0, 5.0]));
        assert!(!eval_filter_op(&pt, &FilterOp::Near(1.0, 1.0, 5)));
    }
}
