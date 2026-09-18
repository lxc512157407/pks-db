//! v1.6 S4：Arrow IPC 载荷编码工具（feature = "payload_formats"）
//!
//! 将 `Vec<HashMap<String, Value>>` 编码为 Arrow IPC stream 的 base64。
//! 返回 None 表示数据为空（语义 = 空结果集，不触发编码）。

/// plan51 A' 出口字节门：编码产物 base64 长度上限，与入口侧
/// `pks-protocol validate.rs` 的 `MAX_DATA_ARROW_B64_LEN`（64MB×1.37）
/// 同值对称——两门之间 wire 契约一致，任一侧超限都不产生"半合法"载荷。
/// 超限时出口回退 JSON（`data_arrow` 缺省），入口直接拒绝。
/// 字面量须带 u64 后缀：裸整数字面量按 i32 推断，64MiB×137 在 const 求值期溢出（E0080）。
pub const MAX_DATA_ARROW_B64_LEN: usize = (64u64 * 1024 * 1024 * 137 / 100) as usize;

/// plan51 A' 出口字节门包装：编码后检查 base64 长度，超限返回 None
/// （调用方回退 JSON 路径——`data_arrow` 缺省、`data` 保持原行）。
/// 阈值参数化是**为可测性**：单测用小阈值验证门行为，生产调用点传
/// [`MAX_DATA_ARROW_B64_LEN`]。
#[cfg(feature = "payload_formats")]
pub fn encode_data_arrow_bounded(
    data: &[std::collections::HashMap<String, serde_json::Value>],
    max_b64_len: usize,
) -> Option<String> {
    let b64 = encode_data_arrow(data)?;
    (b64.len() <= max_b64_len).then_some(b64)
}

#[cfg(feature = "payload_formats")]
pub fn encode_data_arrow(
    data: &[std::collections::HashMap<String, serde_json::Value>],
) -> Option<String> {
    use arrow_array::ArrayRef;
    use arrow_array::RecordBatch;
    use arrow_array::builder::{
        ArrayBuilder, BooleanBuilder, Float64Builder, Int64Builder, StringBuilder,
    };
    use arrow_ipc::writer::StreamWriter;
    use arrow_schema::{DataType, Field, Schema};
    use base64::Engine;

    if data.is_empty() {
        return None;
    }

    // 从第一行推导列名 + 类型（全列同质；首行缺 = Null）。
    // data 非空已在函数开头返回 None 保证。
    let mut keys: Vec<String> = data.first()?.keys().cloned().collect();
    keys.sort(); // 列名排序保证确定性（HashMap 插入序不可跨行保证）
    let mut builders: Vec<Box<dyn ArrayBuilder>> = Vec::new();
    for k in &keys {
        // 扫描全部行推断列类型（优先：String > Float64 > Int64 > Boolean）
        let t = infer_column_type(data, k).unwrap_or(DataType::Utf8);
        builders.push(match t {
            DataType::Utf8 => Box::new(StringBuilder::with_capacity(data.len(), data.len() * 16)),
            DataType::Float64 => Box::new(Float64Builder::with_capacity(data.len())),
            DataType::Int64 => Box::new(Int64Builder::with_capacity(data.len())),
            DataType::Boolean => Box::new(BooleanBuilder::with_capacity(data.len())),
            _ => Box::new(StringBuilder::with_capacity(data.len(), data.len() * 16)),
        });
    }

    append_rows(data, &keys, &mut builders);

    let arrays: Vec<ArrayRef> = builders
        .into_iter()
        .map(|mut b| b.finish())
        .collect();
    let schema = Schema::new(
        keys.iter()
            .zip(arrays.iter())
            .map(|(k, a)| Field::new(k, a.data_type().clone(), true))
            .collect::<Vec<_>>(),
    );
    let batch = RecordBatch::try_new(std::sync::Arc::new(schema), arrays)
        .ok()?;
    let mut buf: Vec<u8> = Vec::with_capacity(batch.get_array_memory_size());
    let mut writer = StreamWriter::try_new(&mut buf, batch.schema().as_ref()).ok()?;
    writer.write(&batch).ok()?;
    writer.finish().ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(buf))
}

/// 扫描一列的全部行推断 Arrow 类型（优先：String > Float64 > Int64 > Boolean；
/// 全空/Null 列默认 Utf8）
#[cfg(feature = "payload_formats")]
fn infer_column_type(
    data: &[std::collections::HashMap<String, serde_json::Value>],
    key: &str,
) -> Option<arrow_schema::DataType> {
    use arrow_schema::DataType;
    use serde_json::Value;
    for row in data {
        match row.get(key) {
            Some(Value::String(_)) => return Some(DataType::Utf8),
            Some(Value::Number(n)) => {
                return Some(if n.is_f64() {
                    DataType::Float64
                } else {
                    DataType::Int64
                })
            }
            Some(Value::Bool(_)) => return Some(DataType::Boolean),
            Some(Value::Null) | None => {}
            _ => {}
        }
    }
    None
}

/// 按推断好的 builder 类型逐行追加值（类型不匹配的值走 to_string 兜底）
#[cfg(feature = "payload_formats")]
fn append_rows(
    data: &[std::collections::HashMap<String, serde_json::Value>],
    keys: &[String],
    builders: &mut [Box<dyn arrow_array::builder::ArrayBuilder>],
) {
    use arrow_array::builder::{
        ArrayBuilder, BooleanBuilder, Float64Builder, Int64Builder, StringBuilder,
    };
    use serde_json::Value;
    for row in data {
        for (i, k) in keys.iter().enumerate() {
            let v = row.get(k);
            // keys 与 builders 同长构建（上方同循环），get 防御性访问
            let Some(builder) = builders.get_mut(i) else {
                continue;
            };
            if let Some(sb) = builder.as_any_mut().downcast_mut::<StringBuilder>() {
                append_utf8(sb, v);
            } else if let Some(fb) = builder.as_any_mut().downcast_mut::<Float64Builder>() {
                match v.and_then(Value::as_f64) {
                    Some(f) => fb.append_value(f),
                    None => fb.append_null(),
                }
            } else if let Some(ib) = builder.as_any_mut().downcast_mut::<Int64Builder>() {
                match v.and_then(Value::as_i64) {
                    Some(i) => ib.append_value(i),
                    None => ib.append_null(),
                }
            } else if let Some(bb) = builder.as_any_mut().downcast_mut::<BooleanBuilder>() {
                match v.and_then(Value::as_bool) {
                    Some(bv) => bb.append_value(bv),
                    None => bb.append_null(),
                }
            }
        }
    }
}

/// Utf8 列追加：字符串直存、Null/缺失补 null、其余类型 to_string 兜底
#[cfg(feature = "payload_formats")]
fn append_utf8(sb: &mut arrow_array::builder::StringBuilder, v: Option<&serde_json::Value>) {
    use serde_json::Value;
    match v {
        Some(Value::String(s)) => sb.append_value(s),
        Some(Value::Null) | None => sb.append_null(),
        Some(other) => sb.append_value(other.to_string()),
    }
}

/// 将 base64(Arrow IPC stream) 解码为 `Vec<HashMap<String, Value>>`。
/// 对称 `encode_data_arrow`：请求侧 Arrow 载荷解码供 BulkInsert 消费。
///
/// - 返回空 Vec 表示解码成功但 batch 为空（空 Arrow IPC stream）。
/// - 解码失败返回 Err（bad base64 / 非 Arrow IPC / schema 不兼容等）。
#[cfg(feature = "payload_formats")]
pub fn decode_data_arrow(
    b64: &str,
) -> Result<Vec<std::collections::HashMap<String, serde_json::Value>>, String> {
    use arrow_array::ArrayRef;
    use arrow_ipc::reader::StreamReader;
    use base64::Engine;

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("invalid base64: {e}"))?;

    let mut reader = StreamReader::try_new(bytes.as_slice(), None)
        .map_err(|e| format!("invalid Arrow IPC stream: {e}"))?;

    let mut rows = Vec::new();
    while let Some(batch_result) = reader.next() {
        let batch = batch_result.map_err(|e| format!("failed to read batch: {e}"))?;
        let schema = batch.schema();
        let fields = schema.fields();
        let num_rows = batch.num_rows();

        for i in 0..num_rows {
            let mut row = std::collections::HashMap::new();
            for (j, field) in fields.iter().enumerate() {
                let col: ArrayRef = batch.column(j).clone();
                let val = arrow_value_to_json(col.as_ref(), i);
                row.insert(field.name().clone(), val);
            }
            rows.push(row);
        }
    }
    Ok(rows)
}

/// 取 Arrow Array 第 i 行的 JSON 值（对称 array_value_to_json，但用于解码侧）。
#[cfg(feature = "payload_formats")]
fn arrow_value_to_json(col: &dyn arrow_array::Array, i: usize) -> serde_json::Value {
    use arrow_array::*;
    use serde_json::{json, Value};

    if col.is_null(i) {
        return Value::Null;
    }

    let any = col.as_any();
    if let Some(a) = any.downcast_ref::<Int64Array>() {
        json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Float64Array>() {
        json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Float32Array>() {
        json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<StringArray>() {
        json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<LargeStringArray>() {
        json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<BooleanArray>() {
        json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<BinaryArray>() {
        json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Decimal128Array>() {
        // i128 unscaled → 按 scale 还原为可读字符串，保持精度
        let raw = a.value(i);
        let scale = a.scale();
        json!(pks_common::decimal::format_decimal_i128(raw, scale as u8))
    } else if let Some(a) = any.downcast_ref::<Date32Array>() {
        let (y, m, d) = civil_from_days(a.value(i));
        json!(format!("{y:04}-{m:02}-{d:02}"))
    } else if let Some(a) = any.downcast_ref::<Time64MicrosecondArray>() {
        let us = a.value(i);
        let (h, mi, s, frac) = time_parts_from_us(us);
        if frac == 0 {
            json!(format!("{h:02}:{mi:02}:{s:02}"))
        } else {
            json!(format!("{h:02}:{mi:02}:{s:02}.{frac:06}"))
        }
    } else if let Some(a) = any.downcast_ref::<TimestampMicrosecondArray>() {
        let us = a.value(i);
        let days = (us.div_euclid(86_400_000_000)) as i32;
        let day_us = us.rem_euclid(86_400_000_000);
        let (y, m, d) = civil_from_days(days);
        let (h, mi, s, frac) = time_parts_from_us(day_us);
        if frac == 0 {
            json!(format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}"))
        } else {
            json!(format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}.{frac:06}"))
        }
    } else if let Some(a) = any.downcast_ref::<Int8Array>() {
        json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Int16Array>() {
        json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Int32Array>() {
        // read_csv 整数默认 Int64，但 DF 投影/聚合中优化的窄列会产 Int32
        json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<UInt8Array>() {
        json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<UInt16Array>() {
        json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<UInt32Array>() {
        json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<UInt64Array>() {
        // u64 > i64::MAX 会溢出 serde_json::Number——统一按字符串保真
        json!(a.value(i).to_string())
    } else if let Some(a) = any.downcast_ref::<TimestampSecondArray>() {
        // 秒 → 微秒（统一走微秒格式化；秒级天然零小数）
        let us = a.value(i) as i64 * 1_000_000;
        let days = (us.div_euclid(86_400_000_000)) as i32;
        let day_us = us.rem_euclid(86_400_000_000);
        let (y, m, d) = civil_from_days(days);
        let (h, mi, s, _) = time_parts_from_us(day_us);
        json!(format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}"))
    } else if let Some(a) = any.downcast_ref::<TimestampMillisecondArray>() {
        let us = a.value(i) * 1_000;
        let days = (us.div_euclid(86_400_000_000)) as i32;
        let day_us = us.rem_euclid(86_400_000_000);
        let (y, m, d) = civil_from_days(days);
        let (h, mi, s, frac) = time_parts_from_us(day_us);
        if frac == 0 {
            json!(format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}"))
        } else {
            json!(format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}.{frac:06}"))
        }
    } else if let Some(a) = any.downcast_ref::<TimestampNanosecondArray>() {
        // 纳秒截断到微秒（PKS Time/Timestamp 上限微秒；截断不四舍五入——
        // 与 pks-datafusion arrow_conv 同口径）
        let us = a.value(i) / 1_000;
        let days = (us.div_euclid(86_400_000_000)) as i32;
        let day_us = us.rem_euclid(86_400_000_000);
        let (y, m, d) = civil_from_days(days);
        let (h, mi, s, frac) = time_parts_from_us(day_us);
        if frac == 0 {
            json!(format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}"))
        } else {
            json!(format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02}.{frac:06}"))
        }
    } else if let Some(a) = any.downcast_ref::<Date64Array>() {
        // 毫秒 → 天（Date64 是毫秒精度 epoch 天）
        let (y, m, d) = civil_from_days((a.value(i) / 86_400_000) as i32);
        json!(format!("{y:04}-{m:02}-{d:02}"))
    } else if let Some(a) = any.downcast_ref::<ListArray>() {
        // List 列（topn list / CTAS [i] 语料）：元素递归解码
        // null 元素由递归入口的 is_null 兜住（Value::Null）
        let inner = a.value(i);
        let vals: Vec<Value> = (0..inner.len())
            .map(|j| arrow_value_to_json(inner.as_ref(), j))
            .collect();
        json!(vals)
    } else {
        // 未覆盖类型兜底：Debug 字符串
        json!(format!("{:?}", col.data_type()))
    }
}

/// epoch 天数 → (年, 月, 日)（Hinnant civil_from_days；与 pks-datafusion
/// arrow_conv 同款实现，pks-executor 无该依赖故本地保留）。
#[cfg(feature = "payload_formats")]
fn civil_from_days(z: i32) -> (i32, u32, u32) {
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
#[cfg(feature = "payload_formats")]
fn time_parts_from_us(us: i64) -> (u32, u32, u32, u32) {
    let total = us.rem_euclid(86_400_000_000) as u64;
    let h = (total / 3_600_000_000) as u32;
    let m = (total / 60_000_000 % 60) as u32;
    let s = (total / 1_000_000 % 60) as u32;
    let frac = (total % 1_000_000) as u32;
    (h, m, s, frac)
}

#[cfg(all(test, feature = "payload_formats"))]
mod s5_decode_tests {
    use super::*;
    use base64::Engine as _;

    /// S5 请求侧解码往返：encode → decode 行集语义相等（列名/值/null 形态）。
    /// 生产端（CTAS router）与本 decode 的契约锁。
    #[test]
    fn s5_decode_data_arrow_roundtrip() {
        let data: Vec<std::collections::HashMap<String, serde_json::Value>> = vec![
            std::collections::HashMap::from([
                ("id".into(), serde_json::json!(1)),
                ("name".into(), serde_json::json!("alice")),
                ("score".into(), serde_json::json!(91.5)),
                ("active".into(), serde_json::json!(true)),
            ]),
            std::collections::HashMap::from([
                ("id".into(), serde_json::json!(2)),
                ("name".into(), serde_json::json!(null)),
                ("score".into(), serde_json::json!(null)),
                ("active".into(), serde_json::json!(false)),
            ]),
        ];
        let b64 = encode_data_arrow(&data).expect("encode");
        let rows = decode_data_arrow(&b64).expect("decode");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].get("id"), Some(&serde_json::json!(1)));
        assert_eq!(rows[0].get("name"), Some(&serde_json::json!("alice")));
        // null 槽位解码为显式 Value::Null（NDJSON 时代是字段缺失——语义一致形态不同）
        assert_eq!(rows[1].get("name"), Some(&serde_json::Value::Null));
        assert_eq!(rows[1].get("active"), Some(&serde_json::json!(false)));
    }

    /// 非法载荷 fail-closed：坏 base64 / 非 Arrow IPC 均为 Err，不 panic。
    #[test]
    fn s5_decode_rejects_garbage() {
        assert!(decode_data_arrow("!!!not-base64!!!").is_err());
        let not_ipc = base64::engine::general_purpose::STANDARD.encode(b"plain text, not arrow");
        assert!(decode_data_arrow(&not_ipc).is_err());
    }
}
