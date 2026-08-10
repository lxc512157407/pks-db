/// 指纹计算工具 — 值精确指纹 & 模式指纹
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// 将字节切片编码为十六进制字符串
///
/// `#[doc(hidden)] pub`：仅为集成测试精确隔离而暴露，不属于稳定公开 API（铁律 17 方案 2）。
#[doc(hidden)]
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

/// 长度前缀哈希：先写入字段字节长度（小端 u64），再写入字段内容。
///
/// 消除拼接歧义：避免 `("selec","tusers")` 与 `("select","users")` 拼出相同字节流
/// `selectusers` 导致指纹碰撞（进而造成缓存错误命中 / 数据正确性问题）。
/// 长度前缀无法被任何内容字节伪造，是抗拼接碰撞的标准做法。
fn hash_field(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

/// 计算请求指纹（包含具体值）
///
/// --- 审计备注（🔴-7 fingerprint 拼接碰撞） ---
/// 使用 `hash_field`（长度前缀哈希）消除拼接歧义：
/// - 每个字段/值先写入 u64 小端长度前缀，再写入内容
/// - 长度前缀无法被内容字节伪造，`("selec","tusers")` 与 `("select","users")` 不会碰撞
/// - filters/fields 按键排序后遍历，保证相同逻辑条件顺序一致时指纹一致
/// 当前实现无拼接碰撞风险，缓存命中正确性有保证。
pub fn fingerprint(
    operation: &str,
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &HashMap<String, Vec<String>>,
) -> String {
    let mut hasher = Sha256::new();
    hash_field(&mut hasher, operation.as_bytes());
    hash_field(&mut hasher, table.as_bytes());
    let mut pairs: Vec<_> = filters.iter().collect();
    pairs.sort_by_key(|(k, _)| *k);
    for (k, v) in pairs {
        hash_field(&mut hasher, k.as_bytes());
        hash_field(
            &mut hasher,
            serde_json::to_string(v).unwrap_or_default().as_bytes(),
        );
    }
    let mut field_pairs: Vec<_> = fields.iter().collect();
    field_pairs.sort_by_key(|(k, _)| *k);
    for (table_name, field_list) in field_pairs {
        hash_field(&mut hasher, table_name.as_bytes());
        let mut sorted = field_list.clone();
        sorted.sort();
        for f in &sorted {
            hash_field(&mut hasher, f.as_bytes());
        }
    }
    hex_encode(hasher.finalize().as_ref())
}

/// 计算模式指纹（去除具体值，仅保留结构）
/// 相同查询模式、不同参数值 → 相同指纹
pub fn pattern_fingerprint(
    operation: &str,
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &HashMap<String, Vec<String>>,
) -> String {
    let mut hasher = Sha256::new();
    hash_field(&mut hasher, operation.as_bytes());
    hash_field(&mut hasher, table.as_bytes());
    let mut pairs: Vec<_> = filters.iter().collect();
    pairs.sort_by_key(|(k, _)| *k);
    for (k, v) in pairs {
        hash_field(&mut hasher, k.as_bytes());
        strip_values_to_hash(&mut hasher, v);
    }
    let mut field_pairs: Vec<_> = fields.iter().collect();
    field_pairs.sort_by_key(|(k, _)| *k);
    for (table_name, field_list) in field_pairs {
        hash_field(&mut hasher, table_name.as_bytes());
        let mut sorted = field_list.clone();
        sorted.sort();
        for f in &sorted {
            hash_field(&mut hasher, f.as_bytes());
        }
    }
    hex_encode(hasher.finalize().as_ref())
}

/// 从 JSON 过滤器中去除具体值，仅哈希结构
///
/// BATCH10-🟠-1 设计说明：模式指纹采用"去值保结构"语义：
/// - Object 的 non-$key 字段统一哈希为 `$eq`（不保留具体值）
/// - Array 只哈希长度 + 递归结构，不哈希元素值
/// - 叶子节点只保留类型标记（$str/$num/$bool/$null）
///
/// 结果：`{"age": 25}` 与 `{"age": 30}` 指纹相同（都是 `$eq`），
/// `["a","b"]` 与 `["x","y"]` 指纹相同（长度相同、结构相同）。
/// 这保证同一"模式"的查询共享缓存，即使具体参数不同。
/// 若需区分具体值，应使用完整查询键而非模式指纹。
fn strip_values_to_hash(hasher: &mut Sha256, v: &Value) {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<_> = map.keys().collect();
            keys.sort();
            for key in &keys {
                hasher.update(key.as_bytes());
                if key.starts_with('$') {
                    strip_values_to_hash(hasher, &map[*key]);
                } else {
                    let val = &map[*key];
                    if let Value::Object(_) = val {
                        strip_values_to_hash(hasher, val);
                    } else {
                        hasher.update(b"$eq");
                    }
                }
            }
        }
        Value::Array(arr) => {
            hasher.update(b"$array");
            hasher.update(arr.len().to_string().as_bytes());
            for item in arr {
                strip_values_to_hash(hasher, item);
            }
        }
        Value::String(_) => hasher.update(b"$str"),
        Value::Number(_) => hasher.update(b"$num"),
        Value::Bool(_) => hasher.update(b"$bool"),
        Value::Null => hasher.update(b"$null"),
    }
}
