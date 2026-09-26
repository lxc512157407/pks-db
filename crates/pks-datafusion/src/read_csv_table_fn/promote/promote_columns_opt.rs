use super::*;
use datafusion::common::Result;
use super::super::lex::{logical_lines, quoted_field_count, split_quote_aware};
use std::sync::Arc;


/// `columns={'name':'TYPE',...}` 选项 → 指定列类型覆盖（DuckDB 显式列定义）。
/// 解析轻量对象字面量（'k':'v' 对），TYPE 按 DuckDB 名映射 Arrow DataType
/// （DECIMAL 默认 (18,3)，BIGINT/DOUBLE/VARCHAR/TIMESTAMP/DATE/TIME）。
/// 名字对不上嗅探列 → 忽略该键（宽容；列名集不匹配的严格报错语料未覆盖）。
pub(crate) fn apply_columns_option(
    schema: datafusion::arrow::datatypes::Schema,
    params: &[(String, String)],
) -> datafusion::arrow::datatypes::Schema {
    use datafusion::arrow::datatypes::{DataType, TimeUnit};
    let Some(raw) = params
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("columns"))
        .map(|(_, v)| v.clone())
    else {
        return schema;
    };
    // 轻量解析 {'a':'T1','b':'T(18,3)'}——引号感知切分（DECIMAL(18,3) 的
    // 括号内逗号不是分隔符）
    let inner = raw.trim().trim_start_matches('{').trim_end_matches('}');
    let mut pairs: Vec<String> = Vec::new();
    {
        let mut cur = String::new();
        let mut in_q = false;
        for c in inner.chars() {
            match c {
                '\'' => {
                    in_q = !in_q;
                    cur.push(c);
                }
                ',' if !in_q => {
                    pairs.push(cur.clone());
                    cur.clear();
                }
                _ => cur.push(c),
            }
        }
        if !cur.trim().is_empty() {
            pairs.push(cur);
        }
    }
    let mut overrides: Vec<(String, DataType)> = Vec::new();
    for pair in pairs {
        let Some((k, v)) = pair.split_once(':') else { continue };
        let k = k.trim().trim_matches('\'').trim_matches('"');
        let v = v.trim().trim_matches('\'').trim_matches('"');
        let dt = match v.to_ascii_uppercase().as_str() {
            "BIGINT" | "INT8" | "LONG" => DataType::Int64,
            "INTEGER" | "INT" | "INT4" => DataType::Int32,
            "SMALLINT" => DataType::Int16,
            "TINYINT" => DataType::Int8,
            "DOUBLE" | "FLOAT8" => DataType::Float64,
            "FLOAT" | "FLOAT4" | "REAL" => DataType::Float32,
            "VARCHAR" | "TEXT" | "STRING" => DataType::Utf8,
            "DATE" => DataType::Date32,
            "TIME" => DataType::Time64(TimeUnit::Microsecond),
            "TIMESTAMP" | "DATETIME" => DataType::Timestamp(TimeUnit::Microsecond, None),
            "DECIMAL" | "NUMERIC" => DataType::Decimal128(18, 3),
            other => {
                // DECIMAL(p,s) 带参形态
                if let Some(rest) = other.strip_prefix("DECIMAL(").or_else(|| other.strip_prefix("NUMERIC(")) {
                    let nums: Vec<&str> = rest.trim_end_matches(')').split(',').collect();
                    if nums.len() == 2 {
                        if let (Ok(p), Ok(s)) = (nums[0].trim().parse::<u8>(), nums[1].trim().parse::<i8>()) {
                            DataType::Decimal128(p, s)
                        } else {
                            continue;
                        }
                    } else if nums.len() == 1 {
                        if let Ok(p) = nums[0].trim().parse::<u8>() {
                            DataType::Decimal128(p, 0)
                        } else {
                            continue;
                        }
                    } else {
                        continue;
                    }
                } else {
                    continue;
                }
            }
        };
        overrides.push((k.to_string(), dt));
    }
    if overrides.is_empty() {
        return schema;
    }
    let fields: Vec<_> = schema
        .fields()
        .iter()
        .map(|f| {
            match overrides.iter().find(|(k, _)| k == f.name()) {
                Some((_, dt)) => f.as_ref().clone().with_data_type(dt.clone()),
                None => f.as_ref().clone(),
            }
        })
        .collect();
    datafusion::arrow::datatypes::Schema::new_with_metadata(fields, schema.metadata().clone())
}

/// 前导零降型：Int64 列采样含 `0` 开头多位数字值 → 改 Utf8（值原样保留，
/// 前导零是语义——邮编/行政区划码）。其余类型零扰动。
pub(crate) fn demote_leading_zero_columns(
    schema: datafusion::arrow::datatypes::Schema,
    content: &str,
    delimiter: u8,
    quote: u8,
    header: bool,
) -> datafusion::arrow::datatypes::Schema {
    use datafusion::arrow::datatypes::DataType;
    let lines = logical_lines(content, delimiter, quote);
    let skip = if header { 1 } else { 0 };
    let sample: Vec<&String> = lines.iter().skip(skip).take(50).collect();
    if sample.is_empty() {
        return schema;
    }
    let has_leading_zero = |vals: Vec<Option<&str>>| -> bool {
        vals.into_iter().flatten().any(|v| {
            let v = v.trim();
            v.len() > 1 && v.starts_with('0') && v.bytes().all(|b| b.is_ascii_digit())
        })
    };
    let col_count = schema.fields().len();
    let demote: Vec<usize> = (0..col_count)
        .filter(|&ci| schema.field(ci).data_type() == &DataType::Int64)
        .filter(|&ci| {
            let vals: Vec<Option<&str>> = sample
                .iter()
                .filter_map(|l| split_quote_aware(l, delimiter).get(ci).copied())
                .map(Some)
                .collect();
            has_leading_zero(vals)
        })
        .collect();
    if demote.is_empty() {
        return schema;
    }
    let fields: Vec<_> = schema
        .fields()
        .iter()
        .enumerate()
        .map(|(i, f)| {
            if demote.contains(&i) {
                f.as_ref().clone().with_data_type(DataType::Utf8)
            } else {
                f.as_ref().clone()
            }
        })
        .collect();
    datafusion::arrow::datatypes::Schema::new_with_metadata(fields, schema.metadata().clone())
}
