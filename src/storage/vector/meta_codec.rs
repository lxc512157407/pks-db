//! 二进制元数据 KV 编解码
//!
//! 内部存储格式（零 JSON 开销）：
//!   [key_len: 1字节][key: key_len字节][val_len: 2字节 LE][val: val_len字节]
//! 接口层 JSON 转换在此完成（铁律一：数据库内二进制，接口层转换）

/// 将 JSON 对象编码为二进制 KV 格式
/// M50 修复：超大条目跳过时记录 warn 日志（含 key 名和跳过计数），不再静默丢弃
pub fn encode_meta_from_json(json_str: &str) -> Option<Vec<u8>> {
    let obj: serde_json::Map<String, serde_json::Value> = serde_json::from_str(json_str).ok()?;
    let mut buf = Vec::new();
    let mut skipped = 0usize;
    for (key, val) in &obj {
        let value_str = match val {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let key_bytes = key.as_bytes();
        let val_bytes = value_str.as_bytes();
        if key_bytes.len() > 255 || val_bytes.len() > 65535 {
            tracing::warn!(
                key = %key,
                key_len = key_bytes.len(),
                val_len = val_bytes.len(),
                "M50: meta entry skipped: key or value exceeds size limit"
            );
            skipped += 1;
            continue;
        }
        buf.push(key_bytes.len() as u8);
        buf.extend_from_slice(key_bytes);
        buf.extend_from_slice(&(val_bytes.len() as u16).to_le_bytes());
        buf.extend_from_slice(val_bytes);
    }
    if skipped > 0 {
        tracing::warn!(
            skipped,
            total = obj.len(),
            "M50: 部分元数据条目因超大被跳过"
        );
    }
    if buf.is_empty() { None } else { Some(buf) }
}

/// 遍历二进制 meta 条目 — decode_meta_to_json 使用
fn for_each_meta_entry(data: &[u8], mut f: impl FnMut(&[u8], &[u8])) {
    let mut pos = 0;
    while pos < data.len() {
        if pos + 1 > data.len() {
            break;
        }
        let key_len = data[pos] as usize;
        pos += 1;
        if pos + key_len > data.len() {
            break;
        }
        let key_bytes = &data[pos..pos + key_len];
        pos += key_len;
        if pos + 2 > data.len() {
            break;
        }
        let val_len = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        pos += 2;
        if pos + val_len > data.len() {
            break;
        }
        let val_bytes = &data[pos..pos + val_len];
        pos += val_len;
        f(key_bytes, val_bytes);
    }
}

/// 从二进制 KV 格式解码为 JSON 字符串（接口层使用）
pub fn decode_meta_to_json(data: &[u8]) -> String {
    let mut map = serde_json::Map::new();
    for_each_meta_entry(data, |key_bytes, val_bytes| {
        let key = match std::str::from_utf8(key_bytes) {
            Ok(s) => s.to_string(),
            Err(e) => {
                tracing::warn!(key_len = key_bytes.len(), error = %e, "M51: invalid UTF-8 in metadata key, skipping entry");
                return;
            }
        };
        let val_str = match std::str::from_utf8(val_bytes) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(key = %String::from_utf8_lossy(key_bytes), val_len = val_bytes.len(), error = %e, "M51: invalid UTF-8 in metadata value, skipping entry");
                return;
            }
        };
        map.insert(key, parse_json_value(val_str));
    });
    serde_json::Value::Object(map).to_string()
}

/// 在二进制元数据中查找指定 key 的值（无需 JSON 解析）
pub fn meta_get_value<'a>(data: &'a [u8], target_key: &[u8]) -> Option<&'a [u8]> {
    let mut pos = 0;
    while pos < data.len() {
        if pos + 1 > data.len() {
            break;
        }
        let key_len = data[pos] as usize;
        pos += 1;
        if pos + key_len > data.len() {
            break;
        }
        let key = &data[pos..pos + key_len];
        pos += key_len;
        if pos + 2 > data.len() {
            break;
        }
        let val_len = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        pos += 2;
        if pos + val_len > data.len() {
            break;
        }
        if key == target_key {
            return Some(&data[pos..pos + val_len]);
        }
        pos += val_len;
    }
    None
}

/// 字符串 → JSON Value（自动推断类型）
fn parse_json_value(s: &str) -> serde_json::Value {
    if s == "true" {
        return serde_json::Value::Bool(true);
    }
    if s == "false" {
        return serde_json::Value::Bool(false);
    }
    if let Ok(n) = s.parse::<i64>() {
        return serde_json::Value::Number(n.into());
    }
    if let Ok(n) = s.parse::<f64>()
        && let Some(num) = serde_json::Number::from_f64(n)
    {
        return serde_json::Value::Number(num);
    }
    serde_json::Value::String(s.to_string())
}
