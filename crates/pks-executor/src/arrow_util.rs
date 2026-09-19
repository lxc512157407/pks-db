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

/// plan51 §5.3 小结果下限：行数低于此值时 arrow 出口回退 JSON
///（IPC schema/帧头/base64 固定成本在小结果占比过高，可能比查询还贵）。
/// 初值 32 为保守结构阈值，release 基准后按直通 vs JSON 交叉点校准
///（见 dispatch_post 编码点注释）。
pub const MIN_ARROW_ROWS: usize = 32;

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
///
/// plan51 P0 直通类型等价基线：本函数（JSON 行→Arrow）只产
/// Utf8/Float64/Int64/Boolean 四种 Arrow 类型——Date/Timestamp/Decimal 列经
/// JSON 物化已成字符串（Utf8）。直通路径（`chunks_to_arrow_b64`）必须只承载
/// schema 类型恰好落在这四类内的列，否则两路径 Arrow 输出类型漂移
/// （如 Timestamp 直通出 Int64、老路径出 Utf8）。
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

// ── plan51 P0：存储列式直通（ColumnarChunk → Arrow IPC base64）──────────
//
// 动机（plan51 §2.2 三重转换税）：现状 arrow 出口走
//   PaxBlock 列块 → scan_rows 行旋转 → HashMap 行 → encode_data_arrow 行→列重建
// 白绕两圈。本模块让 scan_columns 产出的 ColumnarChunk 直接组装 Arrow
// RecordBatch → IPC → base64，省掉行旋转与 HashMap 中间态。
//
// 类型等价契约（与 encode_data_arrow 逐列对齐）：
//   schema FieldType ∈ {I64, F64, Bool, String} 的列可直通（Arrow 类型
//   Int64/Float64/Boolean/Utf8，与老路径推断结果一致）；
//   其余 FieldType（Date/Timestamp/Decimal/Json/Bytes/Enum/…）老路径经
//   JSON 物化产出 Utf8 字符串列，直通若直出原生类型即语义漂移 → 整体降级。
// 列序契约：老路径按 keys.sort() 字典序输出列（encode_data_arrow:46），
// 直通输出列同样按列名字典序排序后组装。

/// 直通 Arrow 类型白名单判定：该 FieldType 的列可否直通组装。
/// I64/F64/Bool → Arrow 同名类型；String → Utf8。其余（数值时间族在老路径
/// 是字符串形态、复杂类型无稳定 Arrow 映射）一律 false，调用方整体降级。
#[cfg(feature = "payload_formats")]
pub fn arrow_passthrough_type(ft: &pks_common::entity::FieldType) -> bool {
    use pks_common::entity::FieldType;
    matches!(ft, FieldType::I64 | FieldType::F64 | FieldType::Bool | FieldType::String)
}

/// ColumnarChunk 列表 → Arrow IPC stream base64（plan51 P0 直通核心）。
///
/// 返回 `Ok(None)` = 前置条件之外的数据面原因**降级**（调用方走老路径）：
/// - 任一 chunk 含 `ChunkColumn::Compact`（行存尾块/待 finalize 块——
///   语义上仍是行形态，直通不承载）
/// - chunk 列的 FieldType 不在四类白名单（类型漂移，见模块注释）
/// - chunk 间 schema 不一致 / 空 chunk 列集（防御，正常不出现）
/// 返回 `Ok(Some(b64))` = 直通产物；`Err` = IPC writer 失败（内伤，上抛）。
///
/// 列名按字典序排序组装（对齐 encode_data_arrow 的 keys.sort() 确定性语义，
/// 按列位置取值的客户端不错位）。行序 = chunks 拼接序（scan_columns 升序 keys）。
#[cfg(feature = "payload_formats")]
pub fn chunks_to_arrow_b64(
    chunks: Vec<pks_common::storage_backend::ColumnarChunk>,
    entity: &pks_common::entity::EntityDef,
) -> Result<Option<String>, String> {
    use arrow_array::{ArrayRef, BooleanArray, Float64Array, Int64Array};
    use arrow_buffer::NullBuffer;
    use arrow_ipc::writer::StreamWriter;
    use arrow_schema::{DataType, Field, Schema};
    use base64::Engine;
    use pks_common::entity::FieldType;
    use pks_common::storage_backend::{ChunkColumn, ColumnarChunk};
    use std::sync::Arc;

    // ── 1. 归并各 chunk 的列集合：以首 chunk 为基准，后续必须同列集 ──
    let Some(first) = chunks.first() else {
        // 空结果集：老路径 encode_data_arrow 对空 data 返回 None（data_arrow
        // 缺省、data 空数组）。直通同语义——None 交调用方按空集处理。
        return Ok(None);
    };
    if first.field_names.is_empty() {
        return Ok(None); // 无列 chunk：防御降级
    }
    // 列名排序（列序契约）；后续 chunk 必须与此集合一致
    let mut sorted_names = first.field_names.clone();
    sorted_names.sort();
    for ch in &chunks {
        let mut names = ch.field_names.clone();
        names.sort();
        if names != sorted_names {
            return Ok(None); // chunk 间 schema 不一致（并发 DDL 中途换列）
        }
    }

    // ── 2. 类型白名单 + entity 字段定位（决定每列的 Arrow DataType）──
    let mut arrow_types: Vec<DataType> = Vec::with_capacity(sorted_names.len());
    for name in &sorted_names {
        let fd = entity
            .fields
            .iter()
            .find(|f| &f.name == name)
            .ok_or_else(|| format!("passthrough: column '{}' not in entity schema", name))?;
        if !arrow_passthrough_type(&fd.field_type) {
            return Ok(None); // 类型漂移面（时间族/Decimal/复杂型）→ 降级
        }
        arrow_types.push(match fd.field_type {
            FieldType::I64 => DataType::Int64,
            FieldType::F64 => DataType::Float64,
            FieldType::Bool => DataType::Boolean,
            _ => DataType::Utf8,
        });
    }

    // ── 3. 逐列拼接所有 chunk 同名列 → Arrow Array ──
    // 名→chunk 内下标（chunk.field_names 顺序与 sorted_names 不同）
    let total_rows: usize = chunks.iter().map(ColumnarChunk::num_rows).sum();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(sorted_names.len());
    for (out_idx, name) in sorted_names.iter().enumerate() {
        let dt = &arrow_types[out_idx];
        let mut col_i64: Vec<i64> = Vec::with_capacity(total_rows);
        let mut col_f64: Vec<f64> = Vec::with_capacity(total_rows);
        let mut col_bool: Vec<bool> = Vec::with_capacity(total_rows);
        // Utf8 列收集 Option<&str> 切片，收尾 StringArray::from 一次组列
        //（VarLenBuffer offsets 是 u32，Arrow StringArray 要 i32 offsets，
        // 借 builder 语义转换而非手搬 offsets 防溢出语义分叉）
        let mut col_str: Vec<Option<std::borrow::Cow<'_, str>>> =
            Vec::with_capacity(total_rows);
        let mut col_nulls: Vec<bool> = Vec::with_capacity(total_rows); // true = null

        for ch in &chunks {
            let ci = ch
                .field_names
                .iter()
                .position(|n| n == name)
                .ok_or_else(|| format!("passthrough: chunk missing column '{}'", name))?;
            match &ch.columns[ci] {
                ChunkColumn::I64 { values, nulls } => {
                    if *dt != DataType::Int64 {
                        return Ok(None); // 列形态与 schema 类型不符（混型表）
                    }
                    for (i, v) in values.iter().enumerate() {
                        col_nulls.push(nulls.bits()[i]);
                        col_i64.push(*v);
                    }
                }
                ChunkColumn::SharedI64 { values, nulls } => {
                    if *dt != DataType::Int64 {
                        return Ok(None);
                    }
                    for (i, v) in values.iter().enumerate() {
                        col_nulls.push(nulls.bits()[i]);
                        col_i64.push(*v);
                    }
                }
                ChunkColumn::F64 { values, nulls } => {
                    if *dt != DataType::Float64 {
                        return Ok(None);
                    }
                    for (i, v) in values.iter().enumerate() {
                        col_nulls.push(nulls.bits()[i]);
                        col_f64.push(*v);
                    }
                }
                ChunkColumn::SharedF64 { values, nulls } => {
                    if *dt != DataType::Float64 {
                        return Ok(None);
                    }
                    for (i, v) in values.iter().enumerate() {
                        col_nulls.push(nulls.bits()[i]);
                        col_f64.push(*v);
                    }
                }
                ChunkColumn::Bool { values, nulls } => {
                    if *dt != DataType::Boolean {
                        return Ok(None);
                    }
                    for (i, v) in values.iter().enumerate() {
                        col_nulls.push(nulls.bits()[i]);
                        col_bool.push(*v);
                    }
                }
                ChunkColumn::SharedBool { values, nulls } => {
                    if *dt != DataType::Boolean {
                        return Ok(None);
                    }
                    for (i, v) in values.iter().enumerate() {
                        col_nulls.push(nulls.bits()[i]);
                        col_bool.push(*v);
                    }
                }
                ChunkColumn::VarStr {
                    bytes,
                    offsets,
                    nulls,
                } => {
                    if *dt != DataType::Utf8 {
                        return Ok(None);
                    }
                    for i in 0..values_len(offsets, nulls) {
                        let is_null = nulls.bits()[i];
                        col_nulls.push(is_null);
                        if is_null {
                            col_str.push(None);
                        } else {
                            let s = &bytes[offsets[i] as usize..offsets[i + 1] as usize];
                            // 存储层 VarStr 按 UTF-8 写入；防御性校验失败按 null
                            //（与 arrow_conv 坏值→null 旧语义一致）
                            col_str.push(std::str::from_utf8(s).ok().map(std::borrow::Cow::Borrowed));
                        }
                    }
                }
                ChunkColumn::SharedVarStr { buf, nulls } => {
                    if *dt != DataType::Utf8 {
                        return Ok(None);
                    }
                    for i in 0..buf.len() {
                        let is_null = nulls.bits()[i];
                        col_nulls.push(is_null);
                        if is_null {
                            col_str.push(None);
                        } else {
                            let s = buf.get(i).unwrap_or(&[]);
                            col_str.push(std::str::from_utf8(s).ok().map(std::borrow::Cow::Borrowed));
                        }
                    }
                }
                // 热区尾块逐值回退列：CompactValue 按目标 Arrow 类型逐值转换
                //（值形态由 schema 白名单保证：I64 列只会有 I64/Null）。老路径
                // JSON 物化对这批行是 to_json/to_string——I64/F64/Bool/Str 原生
                // 值往返无损，逐值直转无漂移。
                ChunkColumn::Compact(vals) => match dt {
                    DataType::Int64 => {
                        for (i, v) in vals.iter().enumerate() {
                            let is_null = v.is_null();
                            col_nulls.push(is_null);
                            col_i64.push(match v {
                                pks_common::value::CompactValue::I64(x) => *x,
                                _ => 0,
                            });
                        }
                    }
                    DataType::Float64 => {
                        for (i, v) in vals.iter().enumerate() {
                            let is_null = v.is_null();
                            col_nulls.push(is_null);
                            col_f64.push(match v {
                                pks_common::value::CompactValue::F64(x) => *x,
                                _ => 0.0,
                            });
                        }
                    }
                    DataType::Boolean => {
                        for (i, v) in vals.iter().enumerate() {
                            let is_null = v.is_null();
                            col_nulls.push(is_null);
                            col_bool.push(matches!(v, pks_common::value::CompactValue::Bool(true)));
                        }
                    }
                    _ => {
                        for (i, v) in vals.iter().enumerate() {
                            let is_null = v.is_null();
                            col_nulls.push(is_null);
                            match v {
                                pks_common::value::CompactValue::SmallStr(ss) => {
                                    col_str.push(Some(std::borrow::Cow::Borrowed(ss.as_str())))
                                }
                                pks_common::value::CompactValue::String(st) => {
                                    col_str.push(Some(std::borrow::Cow::Borrowed(st.as_str())))
                                }
                                _ => col_str.push(None),
                            }
                        }
                    }
                },
                // U64/Decimal128 数值族：老路径 JSON 物化后这些列可能落 Int64 或
                // Utf8（值而定），直通原生 U64/Decimal128 类型即漂移 → 降级
                _ => return Ok(None),
            }
        }

        // 组列（null 位图统一转 Arrow NullBuffer）
        let arr: ArrayRef = match dt {
            DataType::Int64 => Arc::new(Int64Array::new(
                col_i64.into(),
                Some(NullBuffer::from(col_nulls)),
            )),
            DataType::Float64 => Arc::new(Float64Array::new(
                col_f64.into(),
                Some(NullBuffer::from(col_nulls)),
            )),
            DataType::Boolean => Arc::new(BooleanArray::new(
                col_bool.into(),
                Some(NullBuffer::from(col_nulls)),
            )),
            _ => {
                // Utf8：Option<Cow<str>> 逐值追加（null 由 builder 语义承载）
                let mut sb = arrow_array::builder::StringBuilder::with_capacity(
                    col_str.len(),
                    col_str.len() * 16,
                );
                for v in col_str {
                    match v {
                        Some(s) => sb.append_value(s.as_ref()),
                        None => sb.append_null(),
                    }
                }
                Arc::new(sb.finish())
            }
        };
        arrays.push(arr);
    }

    // ── 4. RecordBatch → IPC stream → base64 ──
    let schema = Schema::new(
        sorted_names
            .iter()
            .zip(&arrow_types)
            .map(|(n, t)| Field::new(n.as_str(), t.clone(), true))
            .collect::<Vec<_>>(),
    );
    let batch = arrow_array::RecordBatch::try_new(std::sync::Arc::new(schema), arrays)
        .map_err(|e| format!("passthrough batch assemble: {e}"))?;
    let mut buf: Vec<u8> = Vec::with_capacity(batch.get_array_memory_size());
    let mut writer = StreamWriter::try_new(&mut buf, batch.schema().as_ref())
        .map_err(|e| format!("passthrough ipc init: {e}"))?;
    writer
        .write(&batch)
        .map_err(|e| format!("passthrough ipc write: {e}"))?;
    writer
        .finish()
        .map_err(|e| format!("passthrough ipc finish: {e}"))?;
    Ok(Some(base64::engine::general_purpose::STANDARD.encode(buf)))
}

/// VarStr 列行数（offsets.len()-1 与 nulls 长度取小——防御不一致输入）
#[cfg(feature = "payload_formats")]
fn values_len(offsets: &[u32], nulls: &pks_common::storage_backend::NullMask) -> usize {
    offsets.len().saturating_sub(1).min(nulls.bits().len())
}

