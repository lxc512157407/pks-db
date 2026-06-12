/// PKS-DB 工具函数模块
///
/// 提供通用工具函数：
/// - filter_rows：内存过滤
/// - wildcard_match：SQL LIKE 模式匹配
/// - project_fields：字段投影
/// - values_to_compact：HashMap 转 CompactValue 数组
use crate::error::{PksError, PksResult};
use crate::protocol::{parse_filter, FilterOp};
use regex::Regex as RegexCompiled;
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

use super::types::{CompactValue, Row};

/// 将 HashMap<String, Value> 转换为 CompactValue 数组
pub fn values_to_compact(
    values: &HashMap<String, Value>,
    field_names: &[String],
) -> Vec<CompactValue> {
    field_names
        .iter()
        .map(|name| {
            values
                .get(name)
                .map(|v| CompactValue::from_json_value(v.clone()))
                .unwrap_or(CompactValue::Null)
        })
        .collect()
}

/// 在内存中过滤行数据
pub fn filter_rows(rows: Vec<Row>, filters: &HashMap<String, Value>) -> Vec<Row> {
    if filters.is_empty() {
        return rows;
    }

    // 预编译所有正则表达式，避免每行重新编译
    let mut regex_cache: HashMap<String, RegexCompiled> = HashMap::new();
    for val in filters.values() {
        if let FilterOp::Regex(ref pattern) = parse_filter("", val) {
            if !regex_cache.contains_key(pattern) {
                if let Ok(re) = RegexCompiled::new(pattern) {
                    regex_cache.insert(pattern.clone(), re);
                }
            }
        }
    }

    rows.into_iter()
        .filter(|row| {
            filters.iter().all(|(key, val)| match row.get(key) {
                Some(row_val) => match parse_filter(key, val) {
                    FilterOp::Eq(ref v) => row_val.eq_json(v),
                    FilterOp::Ne(ref v) => !row_val.eq_json(v),
                    FilterOp::Gt(n) => row_val.as_f64().map_or(false, |f| f > n),
                    FilterOp::Gte(n) => row_val.as_f64().map_or(false, |f| f >= n),
                    FilterOp::Lt(n) => row_val.as_f64().map_or(false, |f| f < n),
                    FilterOp::Lte(n) => row_val.as_f64().map_or(false, |f| f <= n),
                    FilterOp::In(ref arr) => arr.iter().any(|v| row_val.eq_json(v)),
                    FilterOp::Nin(ref arr) => !arr.iter().any(|v| row_val.eq_json(v)),
                    FilterOp::Like(ref pattern) => row_val
                        .as_str()
                        .map_or(false, |s| wildcard_match(s, pattern)),
                    FilterOp::NotLike(ref pattern) => row_val
                        .as_str()
                        .map_or(true, |s| !wildcard_match(s, pattern)),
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
                    FilterOp::Regex(ref pattern) => row_val.as_str().map_or(false, |s| {
                        regex_cache.get(pattern).map_or(false, |re| re.is_match(s))
                    }),
                    FilterOp::Between(lo, hi) => {
                        row_val.as_f64().map_or(false, |v| v >= lo && v <= hi)
                    }
                    FilterOp::Not(conditions) => !conditions
                        .iter()
                        .all(|(k, op)| row.get(k).map_or(false, |v| eval_filter_op(v, op))),
                    FilterOp::Or(condition_groups) => condition_groups.iter().any(|conditions| {
                        conditions
                            .iter()
                            .all(|(k, op)| row.get(k).map_or(false, |v| eval_filter_op(v, op)))
                    }),
                    FilterOp::And(condition_groups) => condition_groups.iter().all(|conditions| {
                        conditions
                            .iter()
                            .all(|(k, op)| row.get(k).map_or(false, |v| eval_filter_op(v, op)))
                    }),
                    FilterOp::Nor(condition_groups) => !condition_groups.iter().any(|conditions| {
                        conditions
                            .iter()
                            .all(|(k, op)| row.get(k).map_or(false, |v| eval_filter_op(v, op)))
                    }),
                    FilterOp::Type(ref type_name) => eval_filter_op(row_val, &FilterOp::Type(type_name.clone())),
                    FilterOp::All(ref arr) => eval_filter_op(row_val, &FilterOp::All(arr.clone())),
                    FilterOp::Size(n) => eval_filter_op(row_val, &FilterOp::Size(n)),
                },
                None => matches!(parse_filter(key, val), FilterOp::IsNull(true)),
            })
        })
        .collect()
}

/// Evaluate a single filter op against a CompactValue.
pub fn eval_filter_op(v: &CompactValue, op: &FilterOp) -> bool {
    match op {
        FilterOp::Eq(ref ev) => v.eq_json(ev),
        FilterOp::Ne(ref ev) => !v.eq_json(ev),
        FilterOp::Gt(n) => v.as_f64().map_or(false, |f| f > *n),
        FilterOp::Gte(n) => v.as_f64().map_or(false, |f| f >= *n),
        FilterOp::Lt(n) => v.as_f64().map_or(false, |f| f < *n),
        FilterOp::Lte(n) => v.as_f64().map_or(false, |f| f <= *n),
        FilterOp::In(ref arr) => arr.iter().any(|av| v.eq_json(av)),
        FilterOp::Nin(ref arr) => !arr.iter().any(|av| v.eq_json(av)),
        FilterOp::Like(ref pattern) => v.as_str().map_or(false, |s| wildcard_match(s, pattern)),
        FilterOp::NotLike(ref pattern) => v.as_str().map_or(true, |s| !wildcard_match(s, pattern)),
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
        FilterOp::Regex(ref pattern) => v.as_str().map_or(false, |s| {
            regex::Regex::new(pattern).map_or(false, |re| re.is_match(s))
        }),
        FilterOp::Between(lo, hi) => v.as_f64().map_or(false, |n| n >= *lo && n <= *hi),
        FilterOp::Nor(_) => false, // NOR 由 compound 层处理
        FilterOp::Type(ref type_name) => match type_name.as_str() {
            "string" => v.as_str().is_some(),
            "number" => v.as_f64().is_some(),
            "bool" => matches!(v, CompactValue::Bool(_)),
            "array" => false, // CompactValue 无数组类型，由 JSON 层处理
            "null" => v.is_null(),
            _ => false,
        },
        FilterOp::All(ref arr) => {
            // 字段值必须是数组，且包含 arr 中所有元素
            match v {
                CompactValue::Json(Value::Array(vals)) => {
                    arr.iter().all(|required| {
                        vals.iter().any(|item| {
                            CompactValue::from_json_value(item.clone())
                                .eq_json(required)
                        })
                    })
                }
                _ => false,
            }
        }
        FilterOp::Size(n) => {
            match v {
                CompactValue::Json(Value::Array(vals)) => vals.len() == *n,
                _ => false,
            }
        },
        FilterOp::Not(_) | FilterOp::Or(_) | FilterOp::And(_) => false,
    }
}

pub(crate) fn wildcard_match(s: &str, pattern: &str) -> bool {
    if !pattern.contains('%') && !pattern.contains('_') {
        return s == pattern;
    }
    let mut si = 0;
    let mut pi = 0;
    let s_bytes = s.as_bytes();
    let p_bytes = pattern.as_bytes();
    while si < s_bytes.len() && pi < p_bytes.len() {
        match p_bytes[pi] {
            b'%' => {
                pi += 1;
                if pi == p_bytes.len() {
                    return true;
                }
                while si < s_bytes.len() {
                    if wildcard_match(&s[si..], &pattern[pi..]) {
                        return true;
                    }
                    si += 1;
                }
                return false;
            }
            b'_' => {
                si += 1;
                pi += 1;
            }
            pc => {
                if s_bytes[si] != pc {
                    return false;
                }
                si += 1;
                pi += 1;
            }
        }
    }
    while pi < p_bytes.len() && p_bytes[pi] == b'%' {
        pi += 1;
    }
    si == s_bytes.len() && pi == p_bytes.len()
}

/// 投影字段
pub fn project_fields(
    rows: Vec<Row>,
    fields: &HashMap<String, Vec<String>>,
    table: &str,
) -> Vec<Row> {
    let field_list = match fields.get(table) {
        Some(f) if !f.is_empty() => f,
        _ => return rows,
    };
    rows.into_iter()
        .map(|row| {
            let key = row.key;
            let mut new_field_names = Vec::new();
            let mut new_values: SmallVec<[CompactValue; 8]> = SmallVec::new();
            for (fname, fval) in row.into_iter() {
                if field_list.iter().any(|f| f == &fname) {
                    new_field_names.push(fname);
                    new_values.push(fval);
                }
            }
            Row {
                key,
                field_names: Arc::new(new_field_names),
                values: new_values,
            }
        })
        .collect()
}

/// 应用更新操作（公共函数，供 bitcask_backend 复用）
pub fn apply_update_operation_to_value(
    value: &mut CompactValue,
    op: &crate::protocol::UpdateOperation,
) -> PksResult<()> {
    use crate::protocol::UpdateOperation;

    let result = match op {
        UpdateOperation::Set(v) => Some(CompactValue::from_json_value(v.clone())),
        UpdateOperation::Unset => Some(CompactValue::Null),
        UpdateOperation::Add(v) => value.as_f64().map(|f| CompactValue::F64(f + v)),
        UpdateOperation::Sub(v) => value.as_f64().and_then(|f| {
            let new_val = f - v;
            if new_val < 0.0 {
                None
            } else {
                Some(CompactValue::F64(new_val))
            }
        }),
        UpdateOperation::Mul(v) => value.as_f64().map(|f| CompactValue::F64(f * v)),
        UpdateOperation::Div(v) => {
            if *v == 0.0 {
                return Err(PksError::ValidationError("除数不能为零".into()));
            }
            value.as_f64().map(|f| CompactValue::F64(f / v))
        }
        UpdateOperation::Inc => value.as_f64().map(|f| CompactValue::F64(f + 1.0)),
        UpdateOperation::Dec => value.as_f64().and_then(|f| {
            let new_val = f - 1.0;
            if new_val < 0.0 {
                None
            } else {
                Some(CompactValue::F64(new_val))
            }
        }),
    };

    if let Some(new_value) = result {
        *value = new_value;
        Ok(())
    } else {
        Err(PksError::ValidationError("不支持的原子操作类型".into()))
    }
}

/// 解析快照键
pub fn parse_snapshot_key(key: &str) -> (&str, i64) {
    let parts: Vec<&str> = key.split(':').collect();
    if parts.len() >= 2 {
        if let Ok(k) = parts[1].parse::<i64>() {
            return (parts[0], k);
        }
    }
    ("", 0)
}
