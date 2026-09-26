//! Arrow IPC 编码面（自 arrow_util.rs 1:1 下沉）：行集 → RecordBatch → IPC base64。
#[cfg(feature = "payload_formats")]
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
