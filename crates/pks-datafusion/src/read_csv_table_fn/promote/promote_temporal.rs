use super::*;
use datafusion::common::Result;
use super::super::lex::{logical_lines, quoted_field_count, split_quote_aware};
use std::sync::Arc;


/// 采样检测可提升为时间类型的 Utf8 列（前 50 逻辑行，全列模式一致且
/// 至少 1 个非空样本）。仅对 Utf8 列采样——arrow infer 已推出的 Date32/
/// Date64/Timestamp 列渲染走原生 ISO 通道，重复提升会 downcast panic。
/// header=true 时跳过首行（header 行非数据值会污染采样）。
/// 返回 (列索引, TemporalKind) 列表。
pub(crate) fn detect_temporal_columns(
    content: &str,
    delimiter: u8,
    quote: u8,
    header: bool,
    schema: &datafusion::arrow::datatypes::Schema,
) -> Vec<(usize, TemporalKind)> {
    let lines = logical_lines(content, delimiter, quote);
    let skip = if header { 1 } else { 0 };
    let sample: Vec<&String> = lines.iter().skip(skip).take(50).collect();
    if sample.is_empty() {
        return Vec::new();
    }
    let col_count = sample.iter().map(|l| quoted_field_count(l, delimiter)).max().unwrap_or(0);
        let all_date_fmts = [
        DateFmt::Iso,
        DateFmt::Mdy4,
        DateFmt::Dmy4,
        DateFmt::Mdy2,
        DateFmt::Dmy2,
        DateFmt::YmdDot,
        DateFmt::YmdDot2,
    ];
    let initial: Vec<TemporalKind> = std::iter::once(TemporalKind::Time)
        .chain(all_date_fmts.iter().copied().map(TemporalKind::Date))
        .chain(all_date_fmts.iter().copied().map(TemporalKind::Timestamp))
        .collect();
    let mut kinds: Vec<Option<TemporalKind>> = vec![None; col_count];
    for ci in 0..col_count {
        // 非 Utf8 列（arrow 已推成数值/日期等）不参与提升
        let Some(f) = schema.fields().get(ci) else { continue };
        if f.data_type() != &datafusion::arrow::datatypes::DataType::Utf8 {
            continue;
        }
        let mut cands = initial.clone();
        let mut seen = 0usize;
        for l in &sample {
            let fields = split_quote_aware(l, delimiter);
            let Some(v) = fields.get(ci) else { continue };
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            cands.retain(|k| parse_temporal_value(v, *k).is_some());
            seen += 1;
            if cands.is_empty() {
                break;
            }
        }
        // 至少 1 个非空样本且候选唯一 → 提升；歧义（多候选并存，如 01-01-01）
        // 保守不提升
        kinds[ci] = if seen > 0 && cands.len() == 1 {
            cands.pop()
        } else {
            None
        };
    }
    kinds
        .into_iter()
        .enumerate()
        .filter_map(|(i, k)| k.map(|k| (i, k)))
        .collect()
}

/// 采样检测出的提升映射 → 提升 schema（Utf8 → Time64(us)/Date32/Timestamp(us)）。
pub(crate) fn apply_temporal_promotion(
    schema: datafusion::arrow::datatypes::Schema,
    promote: &[(usize, TemporalKind)],
) -> datafusion::arrow::datatypes::Schema {
    if promote.is_empty() {
        return schema;
    }
    use datafusion::arrow::datatypes::{DataType, TimeUnit};
    let fields: Vec<_> = schema
        .fields()
        .iter()
        .enumerate()
        .map(|(i, f)| {
            match promote.iter().find(|(pi, _)| *pi == i).map(|(_, k)| k) {
                Some(TemporalKind::Time) => {
                    f.as_ref().clone().with_data_type(DataType::Time64(TimeUnit::Microsecond))
                }
                Some(TemporalKind::Date(_)) => {
                    f.as_ref().clone().with_data_type(DataType::Date32)
                }
                Some(TemporalKind::Timestamp(_)) => f
                    .as_ref()
                    .clone()
                    .with_data_type(DataType::Timestamp(TimeUnit::Microsecond, None)),
                None => f.as_ref().clone(),
            }
        })
        .collect();
    datafusion::arrow::datatypes::Schema::new_with_metadata(fields, schema.metadata().clone())
}

/// 把 Utf8 批次按提升映射重建为时间列（值级 parse；非法值 → null）。
/// dateformat/timestampformat 的自定义格式采样检测：列全部非空样本按 chrono
/// 格式解析成功（DuckDB strptime 允许尾随垃圾，近似为取首个逗号前的前缀）
/// 且至少 1 个非空样本 → 该列入选。返回命中的 (列索引, 格式串) 列表。
pub(crate) fn detect_custom_format_columns(
    content: &str,
    delimiter: u8,
    quote: u8,
    header: bool,
    schema: &datafusion::arrow::datatypes::Schema,
    fmt: &str,
) -> Vec<(usize, String)> {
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
    let mut hits: Vec<(usize, String)> = Vec::new();
    for ci in 0..col_count {
        let Some(f) = schema.fields().get(ci) else {
            continue;
        };
        if f.data_type() != &datafusion::arrow::datatypes::DataType::Utf8 {
            continue;
        }
        let mut seen = 0usize;
        let mut ok = true;
        'col: for l in &sample {
            let fields = split_quote_aware(l, delimiter);
            let Some(v) = fields.get(ci) else {
                continue;
            };
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            if parse_strftime_value(v, fmt).is_none() {
                ok = false;
                break 'col;
            }
            seen += 1;
        }
        if ok && seen > 0 {
            hits.push((ci, fmt.to_string()));
        }
    }
    hits
}

/// DuckDB strptime 的部分匹配近似：格式解析取值的首个逗号前前缀
///（`1/2/2023, 12:33 PM` 按 `%m/%d/%Y` → `1/2/2023`）。解析失败返回 None。
pub(crate) fn parse_strftime_value(v: &str, fmt: &str) -> Option<()> {
    // split_quote_aware 的原始字段带引号（"1/2/2023"），先剥；
    // 完整格式匹配（格式串本身可含逗号，如 '%m/%d/%Y, %-I:%-M %p'）。
    let v = v.trim().trim_matches('"').trim();
    if fmt.contains("%H") || fmt.contains("%I") || fmt.contains("%M") || fmt.contains("%S") {
        chrono::NaiveDateTime::parse_from_str(v, fmt).ok().map(|_| ())
    } else {
        chrono::NaiveDate::parse_from_str(v, fmt).ok().map(|_| ())
    }
}

/// 自定义格式列的值级重建：dateformat 列 → Date32、timestampformat 列 →
/// Timestamp(us)（mem_schema 已提升，批内 Utf8 列按格式 parse 重排）。
pub(crate) fn promote_custom_format_batches(
    batches: Vec<datafusion::arrow::record_batch::RecordBatch>,
    date_cols: &[(usize, String)],
    ts_cols: &[(usize, String)],
    promoted_schema: std::sync::Arc<datafusion::arrow::datatypes::Schema>,
) -> Result<Vec<datafusion::arrow::record_batch::RecordBatch>> {
    use datafusion::arrow::array::{
        Array, Date32Array, StringArray, TimestampMicrosecondArray,
    };
    if date_cols.is_empty() && ts_cols.is_empty() {
        return Ok(batches);
    }
    let out = batches
        .into_iter()
        .map(|b| {
            let mut cols: Vec<Arc<dyn Array>> = Vec::with_capacity(b.num_columns());
            for (ci, col) in b.columns().iter().enumerate() {
                let date_fmt = date_cols.iter().find(|(pi, _)| *pi == ci);
                let ts_fmt = ts_cols.iter().find(|(pi, _)| *pi == ci);
                let Some((_, fmt)) = date_fmt.or(ts_fmt) else {
                    cols.push(Arc::clone(col));
                    continue;
                };
                let arr = col
                    .as_any()
                    .downcast_ref::<StringArray>()
                    .expect("custom format promote source must be utf8");
                if ts_fmt.is_some() {
                    let vals: Vec<Option<i64>> = (0..arr.len())
                        .map(|r| {
                            if arr.is_null(r) {
                                return None;
                            }
                            let v = arr.value(r).trim();
                            chrono::NaiveDateTime::parse_from_str(v, fmt)
                                .ok()
                                .or_else(|| {
                                    let prefix = v.split(',').next().unwrap_or(v).trim();
                                    chrono::NaiveDate::parse_from_str(prefix, fmt)
                                        .ok()
                                        .and_then(|d| d.and_hms_opt(0, 0, 0))
                                })
                                .map(|dt| dt.and_utc().timestamp_micros())
                        })
                        .collect();
                    cols.push(Arc::new(TimestampMicrosecondArray::from(vals)));
                } else {
                    let vals: Vec<Option<i32>> = (0..arr.len())
                        .map(|r| {
                            if arr.is_null(r) {
                                return None;
                            }
                            let v = arr.value(r).trim();
                            chrono::NaiveDate::parse_from_str(v, fmt).ok().map(|d| {
                                use chrono::Datelike;
                                d.num_days_from_ce() - 719_163
                            })
                        })
                        .collect();
                    cols.push(Arc::new(Date32Array::from(vals)));
                }
            }
            datafusion::arrow::record_batch::RecordBatch::try_new(
                Arc::clone(&promoted_schema),
                cols,
            )
            .map_err(|e| {
                datafusion::common::DataFusionError::Execution(format!(
                    "read_csv: custom date format promote failed: {e}"
                ))
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(out)
}

pub(crate) fn promote_temporal_batches(
    batches: Vec<datafusion::arrow::record_batch::RecordBatch>,
    promote: &[(usize, TemporalKind)],
    promoted_schema: std::sync::Arc<datafusion::arrow::datatypes::Schema>,
) -> Result<Vec<datafusion::arrow::record_batch::RecordBatch>> {
    use datafusion::arrow::array::{
        Array, Date32Array, StringArray, Time64MicrosecondArray, TimestampMicrosecondArray,
    };
    let out = batches
        .into_iter()
        .map(|b| {
            let mut cols: Vec<Arc<dyn Array>> = Vec::with_capacity(b.num_columns());
            for (ci, col) in b.columns().iter().enumerate() {
                let Some((_, kind)) = promote.iter().find(|(pi, _)| *pi == ci) else {
                    cols.push(Arc::clone(col));
                    continue;
                };
                let arr = col
                    .as_any()
                    .downcast_ref::<StringArray>()
                    .expect("promote source must be utf8");
                match kind {
                    TemporalKind::Date(_) => {
                        let vals: Vec<Option<i32>> = (0..arr.len())
                            .map(|r| {
                                if arr.is_null(r) {
                                    None
                                } else {
                                    parse_temporal_value(arr.value(r), *kind).map(|(d, _)| d)
                                }
                            })
                            .collect();
                        cols.push(Arc::new(Date32Array::from(vals)));
                    }
                    TemporalKind::Time => {
                        let vals: Vec<Option<i64>> = (0..arr.len())
                            .map(|r| {
                                if arr.is_null(r) {
                                    None
                                } else {
                                    parse_temporal_value(arr.value(r), *kind)
                                        .and_then(|(_, u)| u.map(|u| u as i64))
                                }
                            })
                            .collect();
                        cols.push(Arc::new(Time64MicrosecondArray::from(vals)));
                    }
                    TemporalKind::Timestamp(_) => {
                        let vals: Vec<Option<i64>> = (0..arr.len())
                            .map(|r| {
                                if arr.is_null(r) {
                                    None
                                } else {
                                    parse_temporal_value(arr.value(r), *kind).map(|(d, u)| {
                                        d as i64 * 86_400_000_000
                                            + u.unwrap_or(0) as i64
                                    })
                                }
                            })
                            .collect();
                        cols.push(Arc::new(TimestampMicrosecondArray::from(vals)));
                    }
                }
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
