use super::*;
use datafusion::common::Result;
use super::super::lex::{logical_lines, quoted_field_count, split_quote_aware};
use std::sync::Arc;


/// decimal 提升映射 → schema（Utf8 → Decimal128(18, s)）。
pub(crate) fn apply_decimal_promotion(
    schema: datafusion::arrow::datatypes::Schema,
    promote: &[(usize, u8)],
) -> datafusion::arrow::datatypes::Schema {
    if promote.is_empty() {
        return schema;
    }
    let fields: Vec<_> = schema
        .fields()
        .iter()
        .enumerate()
        .map(|(i, f)| match promote.iter().find(|(pi, _)| *pi == i) {
            Some((_, s)) => f
                .as_ref()
                .clone()
                .with_data_type(datafusion::arrow::datatypes::DataType::Decimal128(18, i8::try_from(*s).unwrap_or(18))),
            None => f.as_ref().clone(),
        })
        .collect();
    datafusion::arrow::datatypes::Schema::new_with_metadata(fields, schema.metadata().clone())
}

/// Utf8 批次 → Decimal128 列（文本精确 parse：`3.521` scale 3 → i128 3521）。
pub(crate) fn promote_decimal_batches(
    batches: Vec<datafusion::arrow::record_batch::RecordBatch>,
    promote: &[(usize, u8)],
    promoted_schema: std::sync::Arc<datafusion::arrow::datatypes::Schema>,
) -> Result<Vec<datafusion::arrow::record_batch::RecordBatch>> {
    use datafusion::arrow::array::{Array, Decimal128Array, StringArray};
    let out = batches
        .into_iter()
        .map(|b| {
            let mut cols: Vec<Arc<dyn Array>> = Vec::with_capacity(b.num_columns());
            for (ci, col) in b.columns().iter().enumerate() {
                let Some((_, scale)) = promote.iter().find(|(pi, _)| *pi == ci) else {
                    cols.push(Arc::clone(col));
                    continue;
                };
                let Some(arr) = col.as_any().downcast_ref::<StringArray>() else {
                    // 防御：列非 Utf8（其他管线转换）→ cast 对齐，不 panic
                    let casted = datafusion::arrow::compute::cast(
                        col,
                        &datafusion::arrow::datatypes::DataType::Decimal128(18, *scale as i8),
                    )?;
                    cols.push(casted);
                    continue;
                };
                let vals: Vec<Option<i128>> = (0..arr.len())
                    .map(|r| {
                        if arr.is_null(r) {
                            return None;
                        }
                        let v = arr.value(r).trim();
                        if v.is_empty() {
                            return None;
                        }
                        let (int_part, frac) = match v.split_once('.') {
                            Some((a, b2)) => (a, b2),
                            None => (v, ""),
                        };
                        let neg = int_part.starts_with('-');
                        let int_digits: String = int_part.chars().filter(|c| c.is_ascii_digit()).collect();
                        let s = *scale as usize;
                        // scale 后首位四舍五入（DuckDB DECIMAL cast 口径：
                        // 3.5215...→(18,3) = 3.522，截断会差 1 ulp）
                        let round_up = frac.as_bytes().get(s).is_some_and(|b| *b >= b'5');
                        let kept_frac: String = frac.chars().take(s).collect();
                        // 0<s$：fill '0' + 左对齐 + 宽度 s（右补零）。`<0s$`
                        // 是错的——`0` 会被当 zero-pad 标志忽略，实际补空格，
                        // "2.5" scale3 拼成 "25  " parse 失败静默 null。
                        let mut padded = kept_frac;
                        while padded.len() < s {
                            padded.push('0');
                        }
                        let mut raw: i128 = format!("{int_digits}{padded}")
                            .parse()
                            .ok()?;
                        if round_up {
                            raw += 1;
                        }
                        Some(if neg { -raw } else { raw })
                    })
                    .collect();
                cols.push(Arc::new(
                    Decimal128Array::from(vals).with_precision_and_scale(18, *scale as i8)?,
                ));
            }
            datafusion::arrow::record_batch::RecordBatch::try_new(
                Arc::clone(&promoted_schema),
                cols,
            )
            .map_err(|e| e.into())
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(out)
}

/// DECIMAL 提升（test_decimal 语料实锤）：Float64 列采样全值匹配
/// `^[+-]?\d+.\d+$` 且小数位数一致 → Decimal128(18, s)（DuckDB 嗅探口径
/// DECIMAL(18,s)）。返回 (列索引, scale)。
pub(crate) fn detect_decimal_columns(
    content: &str,
    delimiter: u8,
    quote: u8,
    header: bool,
    schema: &datafusion::arrow::datatypes::Schema,
) -> Vec<(usize, u8)> {
    let lines = logical_lines(content, delimiter, quote);
    let skip = if header { 1 } else { 0 };
    let sample: Vec<&String> = lines.iter().skip(skip).take(50).collect();
    if sample.is_empty() {
        return Vec::new();
    }
    let col_count = sample
        .iter()
        .map(|l| quoted_field_count(l, delimiter))
        .max()
        .unwrap_or(0);
    let mut out = Vec::new();
    for ci in 0..col_count {
        let Some(f) = schema.fields().get(ci) else { continue };
        if f.data_type() != &datafusion::arrow::datatypes::DataType::Float64 {
            continue;
        }
        let mut scale: Option<usize> = None;
        let mut seen = 0usize;
        let mut ok = true;
        for l in &sample {
            let fields = split_quote_aware(l, delimiter);
            let Some(v) = fields.get(ci) else { continue };
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            let vn = v.strip_prefix('-').unwrap_or_else(|| v.strip_prefix('+').unwrap_or(v));
            let Some(dot) = vn.find('.') else {
                ok = false;
                break;
            };
            let (int_part, frac) = (&vn[..dot], &vn[dot + 1..]);
            if int_part.is_empty()
                || frac.is_empty()
                || !vn.chars().all(|c| c.is_ascii_digit() || c == '.')
            {
                ok = false;
                break;
            }
            let s = frac.len();
            match scale {
                None => scale = Some(s),
                Some(prev) if prev != s => {
                    ok = false;
                    break;
                }
                _ => {}
            }
            seen += 1;
        }
        if ok && seen > 0 {
            if let Some(s) = scale {
                out.push((ci, s as u8));
            }
        }
    }
    out
}
