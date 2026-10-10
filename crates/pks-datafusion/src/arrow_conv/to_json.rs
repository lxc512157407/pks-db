use super::*;
use datafusion::arrow::array::{
    Array, BinaryArray, BooleanArray, Date32Array, Decimal128Array, FixedSizeBinaryArray,
    Float32Array, Float64Array, Int64Array, LargeStringArray, StringArray,
    Time64MicrosecondArray, TimestampMicrosecondArray, TimestampMillisecondArray,
    TimestampNanosecondArray, TimestampSecondArray, UInt16Array, UInt32Array, UInt64Array,
    UInt8Array,
};
use datafusion::arrow::datatypes::DataType;
use datafusion::arrow::record_batch::RecordBatch;
use std::collections::HashMap;
/// plan38 C 案：ISO 日期串 "YYYY-MM-DD" → Date32 日序数（Hinnant
/// days_from_civil）。非法格式返回 None（调用方不下推该谓词）。
/// 与 tpch_bench days_to_iso 互为逆变换（数据集 Date32 化同源）。
pub fn iso_to_days(s: &str) -> Option<i32> {
    let bytes = s.as_bytes();
    if bytes.len() != 10 || bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    let digit = |r: std::ops::Range<usize>| -> Option<i32> {
        let mut v = 0i32;
        let seg = bytes.get(r)?;
        for &b in seg {
            if !b.is_ascii_digit() {
                return None;
            }
            v = v * 10 + (b - b'0') as i32;
        }
        Some(v)
    };
    let y = digit(0..4)?;
    let m = digit(5..7)?;
    let d = digit(8..10)?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // days_from_civil（Hinnant）：月份移位（3 月为年首）后 era 压缩
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe - 719468)
}

/// 把 `RecordBatch` 列表转为 JSON 对象行（与 `rows_to_record_batch` 互逆）。
/// 支持基础标量类型（Int64/Float64/Utf8/Boolean/Binary）+ null；未知类型取字符串形式。
/// epoch 天数 → (年, 月, 日)（Hinnant civil_from_days，iso_to_days 的逆变换）。
pub(super) fn civil_from_days(z: i32) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 当天微秒 → (时, 分, 秒, 微秒)。
pub(super) fn time_parts_from_us(us: i64) -> (u32, u32, u32, u32) {
    let total = us.rem_euclid(86_400_000_000) as u64;
    let h = (total / 3_600_000_000) as u32;
    let m = (total / 60_000_000 % 60) as u32;
    let s = (total / 1_000_000 % 60) as u32;
    let frac = (total % 1_000_000) as u32;
    (h, m, s, frac)
}

/// 非有限浮点的 JSON 边界渲染（2026-10-03 修复）：serde_json 对
/// f64 NaN/±inf 序列化为 **Null**（JSON 标准无此字面量）——API/SLT 边界
/// 静默丢值（infinity_test 实锤 "got NULL"）。改为 PG 文本渲染
/// `Infinity`/`-Infinity`/`NaN`（字符串），与 PG 结果文本直接可比。
/// 纳秒时间戳 → 民用时间七元组（年月日时分秒 + 纳秒小数部分）。
fn ts_parts_from_ns(ns: i64) -> (i32, u32, u32, u32, u32, u32, u32) {
    let days = (ns.div_euclid(86_400_000_000_000)) as i32;
    let day_ns = ns.rem_euclid(86_400_000_000_000);
    let (y, m, d) = civil_from_days(days);
    let h = (day_ns / 3_600_000_000_000) as u32;
    let mi = (day_ns % 3_600_000_000_000 / 60_000_000_000) as u32;
    let s = (day_ns % 60_000_000_000 / 1_000_000_000) as u32;
    let frac = (day_ns % 1_000_000_000) as u32;
    (y, m, d, h, mi, s, frac)
}

/// 本地时区偏移后缀（"+HH:MM"/"-HH:MM"，UTC 为 "+00:00"）——PG timestamptz
/// 文本协议按会话时区渲染偏移，此处以运行时本地时区近似（宿主即会话）。
#[allow(dead_code)]
fn local_tz_offset_suffix() -> String {
    use chrono::Offset;
    let off = chrono::Local::now().offset().fix().local_minus_utc();
    let sign = if off < 0 { '-' } else { '+' };
    let a = off.unsigned_abs();
    format!("{sign}{:02}:{:02}", a / 3600, (a % 3600) / 60)
}

fn f64_to_json(v: f64) -> serde_json::Value {    if v.is_nan() {
        serde_json::json!("NaN")
    } else if v.is_infinite() {
        serde_json::json!(if v > 0.0 { "Infinity" } else { "-Infinity" })
    } else {
        serde_json::json!(v)
    }
}

fn f32_to_json(v: f32) -> serde_json::Value {
    if v.is_nan() {
        serde_json::json!("NaN")
    } else if v.is_infinite() {
        serde_json::json!(if v > 0.0 { "Infinity" } else { "-Infinity" })
    } else {
        serde_json::json!(v)
    }
}

pub fn record_batches_to_rows(batches: &[RecordBatch]) -> Vec<serde_json::Value> {
    let mut rows = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        let fields = schema.fields();
        for i in 0..batch.num_rows() {
            let mut obj = serde_json::Map::new();
            for (j, field) in fields.iter().enumerate() {
                obj.insert(
                    field.name().clone(),
                    array_value_to_json(batch.column(j), i),
                );
            }
            rows.push(serde_json::Value::Object(obj));
        }
    }
    rows
}

/// `RecordBatch` → `Vec<(主键 i64, 行 HashMap)>`（供 `TableProvider::insert_into` 写入 PKS 后端）。
///
/// 与 [`record_batches_to_rows`] 的区别：本函数同时提取主键（按 `pk_field_name`），
/// 返回 `insert_many` 直接消费的 `(i64, HashMap<String, Value>)` 格式。
///
/// - 主键字段存在且为整数：取出作为返回元组的 key；同时**保留**在 HashMap 里（与 DSQP insert 行为一致）。
/// - 主键字段缺失或非整数：返回 `Err`（调用方决定是否回退 auto_increment——
///   PKS 的 auto_increment 在 executor 层，storage 层 insert_many 不做，故这里要求显式主键）。
/// 返回类型 (key, 行 map) 即 PKS 行装配契约，加别名会遮蔽字段语义。
#[allow(clippy::type_complexity)]
pub fn record_batches_to_pk_rows(
    batches: &[RecordBatch],
    pk_field_name: &str,
) -> Result<Vec<(i64, HashMap<String, serde_json::Value>)>, String> {
    let mut out = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        let fields = schema.fields();
        // 主键列下标
        let pk_idx = fields
            .iter()
            .position(|f| f.name() == pk_field_name)
            .ok_or_else(|| {
                format!("batch is missing primary key column '{pk_field_name}' (cannot convert, check schema)")
            })?;
        let pk_array = batch.column(pk_idx);
        for i in 0..batch.num_rows() {
            // 提取主键 i64
            let pk = extract_i64(pk_array.as_ref(), i)?;
            // 组装整行
            let mut row_map: HashMap<String, serde_json::Value> = HashMap::new();
            for (j, field) in fields.iter().enumerate() {
                row_map.insert(
                    field.name().clone(),
                    array_value_to_json(batch.column(j), i),
                );
            }
            out.push((pk, row_map));
        }
    }
    Ok(out)
}

/// 自增 PK 通道的 NULL 占位哨兵（pks_provider insert_into 批量分配前标记）
pub const NULL_PK_SENTINEL: i64 = i64::MIN;

/// [`record_batches_to_pk_rows`] 的自增 PK 变体（BATCH-32）：`allow_null_pk=true`
/// 时 PK 列 NULL 行 / 缺 PK 列以 [`NULL_PK_SENTINEL`] 占位（调用方按表高水位
/// 批量分配覆盖 + 行值回填），非 NULL PK 语义不变（照常提取）。
pub fn record_batches_to_pk_rows_allow_null_pk(
    batches: &[RecordBatch],
    pk_field_name: &str,
    allow_null_pk: bool,
) -> Result<Vec<(i64, HashMap<String, serde_json::Value>)>, String> {
    if !allow_null_pk {
        return record_batches_to_pk_rows(batches, pk_field_name);
    }
    let mut out = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        let fields = schema.fields();
        // 主键列下标：缺列（部分列 INSERT）= 整列 NULL 语义
        let pk_idx = fields.iter().position(|f| f.name() == pk_field_name);
        for i in 0..batch.num_rows() {
            let pk = match pk_idx {
                Some(idx) => {
                    let arr = batch.column(idx);
                    if arr.is_null(i) {
                        NULL_PK_SENTINEL
                    } else {
                        extract_i64(arr.as_ref(), i)?
                    }
                }
                None => NULL_PK_SENTINEL,
            };
            let mut row_map: HashMap<String, serde_json::Value> = HashMap::new();
            for (j, field) in fields.iter().enumerate() {
                row_map.insert(
                    field.name().clone(),
                    array_value_to_json(batch.column(j), i),
                );
            }
            out.push((pk, row_map));
        }
    }
    Ok(out)
}

/// 无主键表的行组装（`insert_into` 的无 PK 兜底通道，2026-09-13）：
/// 只组行不提主键——key 由调用方（pks_provider）按表内 max(key)+行序
/// 续号分配，与 DSQP 路径的 auto_id 兜底同语义。返回的 i64 占位恒 0，
/// 调用方以 `(base + 1 + offset)` 覆盖。
pub fn record_batches_to_pk_rows_nopk(
    batches: &[RecordBatch],
) -> Result<Vec<(i64, HashMap<String, serde_json::Value>)>, String> {
    let mut out = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        let fields = schema.fields();
        for i in 0..batch.num_rows() {
            let mut row_map: HashMap<String, serde_json::Value> = HashMap::new();
            for (j, field) in fields.iter().enumerate() {
                row_map.insert(
                    field.name().clone(),
                    array_value_to_json(batch.column(j), i),
                );
            }
            out.push((0, row_map));
        }
    }
    Ok(out)
}

/// 从 Arrow Array 第 `i` 行提取 `i64`（主键用）。支持 Int64/Int32/UInt32 等整数类型。
pub(super) fn extract_i64(col: &dyn Array, i: usize) -> Result<i64, String> {
    use datafusion::arrow::array::{
        Int8Array, Int16Array, Int32Array, Int64Array, UInt8Array, UInt16Array, UInt32Array,
        UInt64Array,
    };
    if col.is_null(i) {
        return Err("primary key field is NULL".into());
    }
    let any = col.as_any();
    if let Some(a) = any.downcast_ref::<Int64Array>() {
        Ok(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Int32Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<Int16Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<Int8Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<UInt32Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<UInt16Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<UInt8Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<UInt64Array>() {
        // u64 → i64 可能溢出，但 PKS 主键是 i64，超大 u64 本就不该作主键
        Ok(a.value(i) as i64)
    } else {
        Err(format!(
            "primary key column type {:?} is not an integer (cannot serve as i64 primary key)",
            col.data_type()
        ))
    }
}

/// 取 Arrow `Array` 第 `i` 行的 JSON 值。
pub(super) fn array_value_to_json(col: &dyn Array, i: usize) -> serde_json::Value {
    if col.is_null(i) {
        return serde_json::Value::Null;
    }
    let any = col.as_any();
    if let Some(a) = any.downcast_ref::<Int64Array>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Float64Array>() {
        f64_to_json(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Float32Array>() {
        // Float32 此前落兜底分支输出类型名字符串 "Float32"（2026-09-13
        // infinity_test 'inf'::FLOAT 探针实锤）——DF 原生 cast 值是 inf。
        f32_to_json(a.value(i))
    } else if let Some(a) = any.downcast_ref::<UInt64Array>() {
        // UInt64 无分支时落兜底输出类型名字符串 "UInt64"（2026-09-20
        // plan55 Phase 4b 生成器 R6 对拍实锤：DF 55 窗口函数家族
        // ROW_NUMBER/COUNT OVER 返回 UInt64，整列被渲染成 "UInt64"）。
        // u64 超 i64 上限时仍可作 JSON number（serde_json 内部存 f64/字符串兼容）。
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<UInt32Array>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<UInt16Array>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<UInt8Array>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<StringArray>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<LargeStringArray>() {
        // plan62 F-02②：string_agg/group_concat 出 LargeUtf8（DF 内置聚合
        // 返回类型），此前落兜底渲染类型名 "LargeUtf8" 字符串。
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<BooleanArray>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<BinaryArray>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Decimal128Array>() {
        // i128 unscaled → 按 scale 还原为可读字符串，保持精度（不走 f64 避免浮点误差）
        let raw = a.value(i);
        let scale = a.scale();
        serde_json::json!(format_decimal_from_i128(raw, scale))
    } else if let Some(a) = any.downcast_ref::<Date32Array>() {
        // 日期 → ISO "YYYY-MM-DD"（DuckDB pinned 口径；civil_from_days 逆变换）
        let (y, m, d) = civil_from_days(a.value(i));
        serde_json::json!(format!("{y:04}-{m:02}-{d:02}"))
    } else if let Some(a) = any.downcast_ref::<Time64MicrosecondArray>() {
        // 时间 → "HH:MM:SS[.ffffff]"（DuckDB TIME 口径：零微秒省略小数）
        let us = a.value(i);
        let (h, m, s, frac) = time_parts_from_us(us);
        if frac == 0 {
            serde_json::json!(format!("{h:02}:{m:02}:{s:02}"))
        } else {
            serde_json::json!(format!("{h:02}:{m:02}:{s:02}.{frac:06}"))
        }
    } else if let Some(a) = any.downcast_ref::<TimestampMicrosecondArray>(
    ) {
        // 时间戳 → "YYYY-MM-DD HH:MM:SS[.ffffff]"（秒精度省略小数）
        let us = a.value(i);
        let days = (us.div_euclid(86_400_000_000)) as i32;
        let day_us = us.rem_euclid(86_400_000_000);
        let (y, m, d) = civil_from_days(days);
        let (h, mi, s, frac) = time_parts_from_us(day_us);
        if frac == 0 {
            serde_json::json!(format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}"))
        } else {
            serde_json::json!(format!(
                "{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}.{frac:06}"
            ))
        }
    } else if let Some(a) = any.downcast_ref::<TimestampNanosecondArray>() {
        // DF 55 默认时间戳精度是 Nanosecond（`::timestamptz`/`now()` 等），
        // 此前无分支落 Debug 兜底——整列渲染成 "Timestamp(Nanosecond, None)"
        // 类型名字符串（pg-regress 26+ 处 tz mismatch 的根，2026-10-03 实锤）。
        // 渲染含 tz 偏移（PG 会话时区口径：值折算本地时区 + "+HH:MM" 后缀）；
        // 字面量原带偏移（-07）由解析层折算成 UTC 纳秒，此处按本地时区还原。
        let ns = a.value(i);
        let (y, m, d, h, mi, s, frac) = ts_parts_from_ns(ns);
        let base = if frac == 0 {
            format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}")
        } else {
            format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}.{frac:09}")
        };
        serde_json::json!(base)
    } else if let Some(a) = any.downcast_ref::<TimestampSecondArray>() {
        let (y, m, d, h, mi, s, _) = ts_parts_from_ns(a.value(i) as i64 * 1_000_000_000);
        serde_json::json!(format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}"))
    } else if let Some(a) = any.downcast_ref::<TimestampMillisecondArray>() {
        let (y, m, d, h, mi, s, frac) = ts_parts_from_ns(a.value(i) as i64 * 1_000_000);
        let base = if frac == 0 {
            format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}")
        } else {
            format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}.{frac:03}")
        };
        serde_json::json!(base)
    } else {
        // 未覆盖的类型（Date32/TimestampSecond/Enum/List/Struct 等）：
        // 兜底用 DataType 的 Debug 字符串，避免丢列。
        // Decimal128 已在上方单独处理（还原为精度安全的字符串）。
        serde_json::json!(format!("{:?}", col.data_type()))
    }
}
