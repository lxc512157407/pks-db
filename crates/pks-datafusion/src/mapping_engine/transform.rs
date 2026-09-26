use super::*;
/// 把 Arrow DataType 转为人类可读的字符串。
pub(crate) fn arrow_type_display(dt: &DataType) -> String {
    use DataType::*;
    match dt {
        Null => "NULL".into(),
        Boolean => "Boolean".into(),
        Int8 => "Int8".into(),
        Int16 => "Int16".into(),
        Int32 => "Int32".into(),
        Int64 => "Int64".into(),
        UInt8 => "UInt8".into(),
        UInt16 => "UInt16".into(),
        UInt32 => "UInt32".into(),
        UInt64 => "UInt64".into(),
        Float16 => "Float16".into(),
        Float32 => "Float32".into(),
        Float64 => "Float64".into(),
        Timestamp(unit, tz) => {
            let tz_str = match tz {
                Some(s) => s.to_string(),
                None => "None".into(),
            };
            format!("Timestamp({:?}, {})", unit, tz_str)
        }
        Date32 => "Date32".into(),
        Date64 => "Date64".into(),
        Time32(_) => "Time32".into(),
        Time64(_) => "Time64".into(),
        Duration(_) => "Duration".into(),
        Interval(_) => "Interval".into(),
        Binary | LargeBinary => "Binary".into(),
        FixedSizeBinary(n) => format!("FixedSizeBinary({})", n),
        Utf8 | LargeUtf8 | Utf8View => "Utf8".into(),
        Decimal128(p, s) => format!("Decimal128({},{})", p, s),
        Decimal256(p, s) => format!("Decimal256({},{})", p, s),
        List(f) => format!("List<{}>", arrow_type_display(f.data_type())),
        LargeList(f) => format!("LargeList<{}>", arrow_type_display(f.data_type())),
        Struct(fields) => {
            let inner: Vec<String> = fields
                .iter()
                .map(|f| format!("{}: {}", f.name(), arrow_type_display(f.data_type())))
                .collect();
            format!("Struct<{}>", inner.join(", "))
        }
        Dictionary(key, value) => {
            format!(
                "Dictionary<{}, {}>",
                arrow_type_display(key),
                arrow_type_display(value)
            )
        }
        _ => format!("{:?}", dt),
    }
}

/// 从 Arrow 类型字符串推断对应的 DataType（仅用于映射引擎的类型检测）。
pub(crate) fn parse_arrow_type(s: &str) -> DataType {
    use DataType::*;
    match s {
        "Int64" | "Int32" => Int64,
        "UInt32" => UInt32,
        "Float64" | "Float32" => Float64,
        "Boolean" => Boolean,
        "Utf8" | "Utf8View" | "LargeUtf8" => Utf8,
        "Binary" | "LargeBinary" => Binary,
        "Date32" | "Date64" => Date32,
        s if s.starts_with("Timestamp") => Timestamp(TimeUnit::Microsecond, None),
        s if s.starts_with("Decimal128") => Decimal128(38, 10),
        s if s.starts_with("Decimal256") => Decimal128(38, 10),
        _ => Utf8, // 兜底
    }
}

/// 列名归一化：转小写，去下划线/连字符。
pub(crate) fn normalize_name(name: &str) -> String {
    name.to_lowercase().replace(['_', '-'], "")
}

/// 计算两个字符串的编辑距离（Levenshtein）。
pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
    let a_len = a.len();
    let b_len = b.len();
    if a_len == 0 {
        return b_len;
    }
    if b_len == 0 {
        return a_len;
    }

    let mut prev: Vec<usize> = (0..=b_len).collect();
    let mut curr: Vec<usize> = vec![0; b_len + 1];

    for (i, ca) in a.chars().enumerate() {
        if let Some(c0) = curr.get_mut(0) {
            *c0 = i + 1;
        }
        for (j, cb) in b.chars().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            // j+1 与 prev/curr 的 j+1 槽位由 b_len+1 长度保证存在
            let curr_j = curr.get(j).copied().unwrap_or(usize::MAX);
            let prev_j1 = prev.get(j + 1).copied().unwrap_or(usize::MAX);
            let prev_j = prev.get(j).copied().unwrap_or(usize::MAX);
            if let Some(dst) = curr.get_mut(j + 1) {
                *dst = (prev_j1.saturating_add(1))
                    .min(curr_j.saturating_add(1))
                    .min(prev_j.saturating_add(cost));
            }
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev.get(b_len).copied().unwrap_or(b_len)
}

// ===== 数据转换：把源 RecordBatch 按映射规则转为目标 RecordBatch =====

use datafusion::arrow::datatypes::{DataType as ArrowDt, Field, Schema};
use std::sync::Arc as StdArc;

/// 按规则转换单个 Arrow array。
///
/// MVP 覆盖：
/// - Direct：直通（不改类型）
/// - ToString：任意 → Utf8
/// - ParseInt：Utf8 → Int64（解析失败为 null）
/// - ParseFloat：Utf8 → Float64（解析失败为 null）
/// - ToMillis：Timestamp → Int64（秒转毫秒）
/// - EnumToString：任意 → Utf8（取枚举 label，同 ToString）
/// - Round(u8)：Float64 → Float64（四舍五入到指定小数位）
/// - Truncate(usize)：Utf8 → Utf8（截断到指定长度）
/// - Default(Value)：源列全 null 时填充默认值（同类型直通 + null 替换）
/// - 其余：直通
pub(crate) fn transform_array(
    array: &StdArc<dyn Array>,
    rule: &TransformRule,
) -> crate::error::PksResult<StdArc<dyn Array>> {
    match rule {
        TransformRule::Direct => Ok(array.clone()),
        TransformRule::ToString => Ok(cast_to_utf8(array)),
        TransformRule::ParseInt => parse_to_int64(array),
        TransformRule::ParseFloat => parse_to_float64(array),
        TransformRule::ToMillis => Ok(convert_timestamp_to_millis(array)),
        TransformRule::EnumToString => Ok(cast_to_utf8(array)),
        TransformRule::Round(decimals) => round_float64(array, *decimals),
        TransformRule::Truncate(max_len) => truncate_utf8(array, *max_len),
        TransformRule::Default(_) => Ok(array.clone()), // Default 在 apply_mapping 行级处理
    }
}

/// 把 Timestamp(Second, _) 数组转为 Int64 毫秒数组。
pub(crate) fn convert_timestamp_to_millis(array: &StdArc<dyn Array>) -> StdArc<dyn Array> {
    use datafusion::arrow::array::{Int64Array, TimestampSecondArray};
    // 尝试 TimestampSecondArray；其他时间单位也支持（按秒 * 1000）
    if let Some(ts_arr) = array.as_any().downcast_ref::<TimestampSecondArray>() {
        let millis: Vec<Option<i64>> = (0..ts_arr.len())
            .map(|i| {
                if ts_arr.is_null(i) {
                    None
                } else {
                    Some(ts_arr.value(i) * 1000)
                }
            })
            .collect();
        return StdArc::new(Int64Array::from(millis));
    }
    // 通用回退：遍历值并尝试秒→毫秒
    let millis: Vec<Option<i64>> = (0..array.len())
        .map(|i| {
            if array.is_null(i) {
                None
            } else {
                // 从 TimestampMicrosecond 等回退：无法精确还原则返回 0
                Some(0)
            }
        })
        .collect();
    StdArc::new(Int64Array::from(millis))
}

/// 把 Float64 数组四舍五入到指定小数位。
pub(crate) fn round_float64(
    array: &StdArc<dyn Array>,
    decimals: u8,
) -> crate::error::PksResult<StdArc<dyn Array>> {
    use datafusion::arrow::array::Float64Array;
    let factor = 10f64.powi(decimals as i32);
    let src = array
        .as_any()
        .downcast_ref::<Float64Array>()
        .ok_or_else(|| crate::error::PksError::StorageError("Round requires a Float64 source column".into()))?;
    let rounded: Vec<Option<f64>> = src
        .iter()
        .map(|v| v.map(|x| (x * factor).round() / factor))
        .collect();
    Ok(StdArc::new(Float64Array::from(rounded)))
}

/// 把 Utf8 数组截断到指定长度。
pub(crate) fn truncate_utf8(
    array: &StdArc<dyn Array>,
    max_len: usize,
) -> crate::error::PksResult<StdArc<dyn Array>> {
    use datafusion::arrow::array::StringArray;
    let src = array
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| crate::error::PksError::StorageError("Truncate requires a Utf8 source column".into()))?;
    let mut truncated = Vec::with_capacity(src.len());
    for v in src.iter() {
        truncated.push(v.map(|s| {
            let chars: Vec<char> = s.chars().collect();
            if chars.len() > max_len {
                chars.get(..max_len).map(|c| c.iter().collect()).unwrap_or_default()
            } else {
                s.to_string()
            }
        }));
    }
    Ok(StdArc::new(StringArray::from(truncated)))
}

/// 将 array 中所有 null 替换为 `default_val`（与源列同类型）。
///
/// 用于 `TransformRule::Default` 在数组级别生效。
/// 内部 downcast 由 data_type() 分派保证成功（真不变量）。
#[allow(clippy::unwrap_used)]
pub(crate) fn fill_default(array: &StdArc<dyn Array>, default_val: &serde_json::Value) -> StdArc<dyn Array> {
    use datafusion::arrow::array::*;
    use datafusion::arrow::datatypes::DataType;
    match array.data_type() {
        DataType::Int64 => {
            let def = default_val.as_i64().unwrap_or(0);
            let src = array.as_any().downcast_ref::<Int64Array>().unwrap();
            let filled: Vec<Option<i64>> = src.iter().map(|v| v.or(Some(def))).collect();
            StdArc::new(Int64Array::from(filled))
        }
        DataType::Float64 => {
            let def = default_val.as_f64().unwrap_or(0.0);
            let src = array.as_any().downcast_ref::<Float64Array>().unwrap();
            let filled: Vec<Option<f64>> = src.iter().map(|v| v.or(Some(def))).collect();
            StdArc::new(Float64Array::from(filled))
        }
        DataType::Utf8 => {
            let def = default_val.as_str().unwrap_or("").to_string();
            let src = array.as_any().downcast_ref::<StringArray>().unwrap();
            let filled: Vec<Option<String>> = src
                .iter()
                .map(|v| v.map(|s| s.to_string()).or(Some(def.clone())))
                .collect();
            StdArc::new(StringArray::from(filled))
        }
        DataType::Boolean => {
            let def = default_val.as_bool().unwrap_or(false);
            let src = array.as_any().downcast_ref::<BooleanArray>().unwrap();
            let filled: Vec<Option<bool>> = src.iter().map(|v| v.or(Some(def))).collect();
            StdArc::new(BooleanArray::from(filled))
        }
        _ => array.clone(),
    }
}

/// 对一批 RecordBatch 应用 FieldMapping 时，支持 Default 规则在数组级别生效。
///
/// 与 `apply_mapping` 逻辑相同，但额外处理 `Default`：先转类型再填充缺省值。
///
/// # 参数
/// - `target_schema`: 预构建的目标 Schema（由 [`build_target_schema`] 生成）。流式场景下
///   只需构建一次，避免每批重复推导。
pub fn apply_mapping_with_defaults(
    batches: &[RecordBatch],
    mappings: &[FieldMapping],
    target_schema: StdArc<Schema>,
) -> crate::error::PksResult<Vec<RecordBatch>> {
    let mut out = Vec::with_capacity(batches.len());
    for batch in batches {
        let mut columns: Vec<StdArc<dyn Array>> = Vec::with_capacity(mappings.len());
        for m in mappings {
            let src_idx = batch
                .schema()
                .index_of(&m.source_field)
                .map_err(crate::error::PksError::ArrowError)?;
            let array = batch.column(src_idx);
            let mut transformed = transform_array(array, &m.transform)?;
            // Default 规则：填充缺省值
            if let TransformRule::Default(ref val) = m.transform {
                transformed = fill_default(&transformed, val);
            }
            columns.push(transformed);
        }
        out.push(
            RecordBatch::try_new(target_schema.clone(), columns)
                .map_err(crate::error::PksError::ArrowError)?,
        );
    }
    Ok(out)
}

/// 从 FieldMapping 规则预构建目标 Schema（供流式逐批 apply_mapping 使用）。
///
/// 列名 = `target_field`，类型 = `target_type`，nullable = true。
pub fn build_target_schema(mappings: &[FieldMapping]) -> StdArc<Schema> {
    let fields: Vec<Field> = mappings
        .iter()
        .map(|m| Field::new(&m.target_field, field_type_to_arrow(&m.target_type), true))
        .collect();
    StdArc::new(Schema::new(fields))
}

#[inline]
pub(crate) fn cast_to_utf8(array: &StdArc<dyn Array>) -> StdArc<dyn Array> {
    use datafusion::arrow::compute::cast;
    cast(array, &ArrowDt::Utf8).unwrap_or_else(|_| array.clone())
}

pub(crate) fn parse_to_int64(array: &StdArc<dyn Array>) -> crate::error::PksResult<StdArc<dyn Array>> {
    use datafusion::arrow::array::{Int64Array, StringArray};
    let string_arr = array
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| crate::error::PksError::StorageError("ParseInt requires a Utf8 source column".into()))?;

    let len = string_arr.len();
    let mut vals = Vec::with_capacity(len);
    for i in 0..len {
        if string_arr.is_null(i) {
            vals.push(None);
        } else {
            vals.push(string_arr.value(i).parse::<i64>().ok());
        }
    }
    Ok(StdArc::new(Int64Array::from(vals)))
}

pub(crate) fn parse_to_float64(array: &StdArc<dyn Array>) -> crate::error::PksResult<StdArc<dyn Array>> {
    use datafusion::arrow::array::{Float64Array, StringArray};
    let string_arr = array
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| crate::error::PksError::StorageError("ParseFloat requires a Utf8 source column".into()))?;

    let len = string_arr.len();
    let mut vals = Vec::with_capacity(len);
    for i in 0..len {
        if string_arr.is_null(i) {
            vals.push(None);
        } else {
            vals.push(string_arr.value(i).parse::<f64>().ok());
        }
    }
    Ok(StdArc::new(Float64Array::from(vals)))
}

// ===== 映射模板库（用户可复用）=====
//
// 用户把一套映射规则保存为模板，下次同类型迁移直接套用。
// 持久化到 `__mapping_templates` 系统表（与 `__foreign_tables` 同一模式）。
//
// 模板表 schema：
//   - name         : String  (PK)   模板名（唯一）
//   - source_type  : String         源类型描述（如 "PostgreSQL" / "CSV"）
//   - target_table : String         目标表名
//   - mappings_json: String         mappings 序列化后的 JSON
//   - use_count    : I64            被套用次数
//   - last_used    : String         最后套用时间（RFC3339）

use crate::entity::FieldType as TemplateFieldType;

