use super::*;
/// Str 列：写入 VarLenBuffer + bloom 过滤器，Null/缺省标 null 并写空字节。
pub(super) fn build_str_value_column(
    rows: &[(i64, Vec<Value>)],
    col_idx: usize,
    field_name: &str,
    bloom: &mut FieldBloomFilters,
    null_bitmap: &mut [bool],
) -> TypedColumn {
    let mut buf = VarLenBuffer::with_capacity(rows.len());
    let bf = bloom.get_or_create(field_name, rows.len() as u32);
    for (i, (_, values)) in rows.iter().enumerate() {
        match values.get(col_idx) {
            Some(Value::String(s)) => {
                bf.insert_str(s);
                buf.push_string(s.clone());
            }
            Some(Value::Number(n)) => {
                let s = n.to_string();
                bf.insert_str(&s);
                buf.push_string(s);
            }
            Some(Value::Bool(b)) => {
                let s = b.to_string();
                bf.insert_str(&s);
                buf.push_string(s);
            }
            Some(Value::Null) | None => {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                buf.push(&[]);
            }
            Some(other) => {
                let s = other.to_string();
                bf.insert_str(&s);
                buf.push_string(s);
            }
        }
    }
    TypedColumn::Str(std::sync::Arc::new(buf))
}

/// Decimal 列：从 Vec<Value> 解析一次存 i128（schema 驱动，零推断）。
pub(super) fn build_decimal_value_column(
    rows: &[(i64, Vec<Value>)],
    col_idx: usize,
    scale: u8,
    null_bitmap: &mut [bool],
) -> TypedColumn {
    let mut buf = Vec::with_capacity(rows.len());
    for (i, (_, values)) in rows.iter().enumerate() {
        // 统一取文本形态 parse（Number 不走 as_f64 保精度）；
        // 脏值（parse 失败）置 null 位而非静默 0.00（与 Arrow 出口语义一致）
        let text: Option<std::borrow::Cow<'_, str>> = match values.get(col_idx) {
            Some(Value::String(s)) => Some(std::borrow::Cow::Borrowed(s.as_str())),
            Some(v @ (Value::Number(_) | Value::Bool(_))) => {
                Some(std::borrow::Cow::Owned(v.to_string()))
            }
            _ => None, // Null / 缺列 / Array / Object 等非数值形态
        };
        match text.and_then(|t| {
            pks_common::decimal::parse_decimal_to_i128(&t, scale)
        }) {
            Some(raw) => buf.push(raw),
            None => {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                buf.push(0);
            }
        }
    }
    TypedColumn::Decimal128(std::sync::Arc::new(buf), scale)
}

/// I64 列 fuse 构建：memcpy + 单遍 min/max；非空时附 zone_map。
pub(super) fn build_typed_i64_column(data: &[i64]) -> (TypedColumn, Option<ZoneMap>) {
    let mut buf = Vec::with_capacity(data.len());
    let mut min_v = i64::MAX;
    let mut max_v = i64::MIN;
    for &x in data {
        buf.push(x);
        if x < min_v {
            min_v = x;
        }
        if x > max_v {
            max_v = x;
        }
    }
    let zone_map = if data.is_empty() {
        None
    } else {
        Some(ZoneMap {
            min: ColumnValue::I64(min_v),
            max: ColumnValue::I64(max_v),
            null_count: 0,
            distinct_count: 0,
        })
    };
    (TypedColumn::I64(std::sync::Arc::new(buf)), zone_map)
}

/// F64 列 fuse 构建：memcpy + 单遍 min/max；非空时附 zone_map。
pub(super) fn build_typed_f64_column(data: &[f64]) -> (TypedColumn, Option<ZoneMap>) {
    let mut buf = Vec::with_capacity(data.len());
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for &x in data {
        buf.push(x);
        if x < min_v {
            min_v = x;
        }
        if x > max_v {
            max_v = x;
        }
    }
    let zone_map = if data.is_empty() {
        None
    } else {
        Some(ZoneMap {
            min: ColumnValue::F64(min_v),
            max: ColumnValue::F64(max_v),
            null_count: 0,
            distinct_count: 0,
        })
    };
    (TypedColumn::F64(std::sync::Arc::new(buf)), zone_map)
}

/// Str 列构建：写入 VarLenBuffer + bloom 过滤器。
pub(super) fn build_typed_str_column(
    data: &[&str],
    field_names: &[String],
    col_idx: usize,
    num_rows: usize,
    bloom: &mut FieldBloomFilters,
) -> TypedColumn {
    let mut buf = VarLenBuffer::with_capacity(num_rows);
    let field_name = field_names.get(col_idx).map(|s| s.as_str()).unwrap_or("");
    let bf = bloom.get_or_create(field_name, num_rows as u32);
    for &s in data {
        bf.insert_str(s);
        buf.push(s.as_bytes());
    }
    TypedColumn::Str(std::sync::Arc::new(buf))
}
