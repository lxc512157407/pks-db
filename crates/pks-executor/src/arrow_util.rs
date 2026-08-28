//! v1.6 S4：Arrow IPC 载荷编码工具（feature = "payload_formats"）
//!
//! 将 `Vec<HashMap<String, Value>>` 编码为 Arrow IPC stream 的 base64。
//! 返回 None 表示数据为空（语义 = 空结果集，不触发编码）。




#[cfg(feature = "payload_formats")]
pub fn encode_data_arrow(
    data: &[std::collections::HashMap<String, serde_json::Value>],
) -> Option<String> {
    use arrow_array::{ArrayRef, RecordBatch};
    use arrow_array::builder::{
        ArrayBuilder, BooleanBuilder, Float64Builder, Int64Builder, StringBuilder,
    };
    use arrow_ipc::writer::StreamWriter;
    use arrow_schema::{DataType, Field, Schema};
    use base64::Engine;
    use serde_json::Value;

    if data.is_empty() {
        return None;
    }

    // 从第一行推导列名 + 类型（全列同质；首行缺 = Null）
    let mut keys: Vec<String> = data[0].keys().cloned().collect();
    keys.sort(); // 列名排序保证确定性（HashMap 插入序不可跨行保证）
    let mut builders: Vec<Box<dyn ArrayBuilder>> = Vec::new();
    for k in &keys {
        // 扫描全部行推断列类型（优先：String > Float64 > Int64 > Boolean）
        let mut typ: Option<DataType> = None;
        for row in data.iter() {
            let v = row.get(k);
            match v {
                Some(Value::String(_)) => {
                    typ = Some(DataType::Utf8);
                    break;
                }
                Some(Value::Number(n)) => {
                    if n.is_f64() {
                        typ = Some(DataType::Float64);
                    } else {
                        typ = Some(DataType::Int64);
                    }
                    break;
                }
                Some(Value::Bool(_)) => {
                    typ = Some(DataType::Boolean);
                    break;
                }
                Some(Value::Null) | None => {}
                _ => {}
            }
        }
        let t = typ.unwrap_or(DataType::Utf8);
        builders.push(match t {
            DataType::Utf8 => Box::new(StringBuilder::with_capacity(data.len(), data.len() * 16)),
            DataType::Float64 => Box::new(Float64Builder::with_capacity(data.len())),
            DataType::Int64 => Box::new(Int64Builder::with_capacity(data.len())),
            DataType::Boolean => Box::new(BooleanBuilder::with_capacity(data.len())),
            _ => Box::new(StringBuilder::with_capacity(data.len(), data.len() * 16)),
        });
    }

    for row in data {
        for (i, k) in keys.iter().enumerate() {
            let v = row.get(k);
            let builder = builders[i].as_mut();
            if let Some(sb) = builder.as_any_mut().downcast_mut::<StringBuilder>() {
                match v {
                    Some(Value::String(s)) => sb.append_value(s),
                    Some(Value::Null) | None => sb.append_null(),
                    Some(other) => sb.append_value(&other.to_string()),
                }
            } else if let Some(fb) = builder.as_any_mut().downcast_mut::<Float64Builder>() {
                match v.and_then(|vv| vv.as_f64()) {
                    Some(f) => fb.append_value(f),
                    None => fb.append_null(),
                }
            } else if let Some(ib) = builder.as_any_mut().downcast_mut::<Int64Builder>() {
                match v.and_then(|vv| vv.as_i64()) {
                    Some(i) => ib.append_value(i),
                    None => ib.append_null(),
                }
            } else if let Some(bb) = builder.as_any_mut().downcast_mut::<BooleanBuilder>() {
                match v.and_then(|vv| vv.as_bool()) {
                    Some(bv) => bb.append_value(bv),
                    None => bb.append_null(),
                }
            }
        }
    }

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
