/// 指纹计算工具 — 值精确指纹 & 模式指纹
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// 将字节切片编码为十六进制字符串
pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

/// 计算请求指纹（包含具体值）
pub fn fingerprint(
    operation: &str,
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &HashMap<String, Vec<String>>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(operation.as_bytes());
    hasher.update(table.as_bytes());
    let mut pairs: Vec<_> = filters.iter().collect();
    pairs.sort_by_key(|(k, _)| *k);
    for (k, v) in pairs {
        hasher.update(k.as_bytes());
        hasher.update(serde_json::to_string(v).unwrap_or_default().as_bytes());
    }
    let mut field_pairs: Vec<_> = fields.iter().collect();
    field_pairs.sort_by_key(|(k, _)| *k);
    for (table_name, field_list) in field_pairs {
        hasher.update(table_name.as_bytes());
        let mut sorted = field_list.clone();
        sorted.sort();
        for f in &sorted {
            hasher.update(f.as_bytes());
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
    hasher.update(operation.as_bytes());
    hasher.update(table.as_bytes());
    let mut pairs: Vec<_> = filters.iter().collect();
    pairs.sort_by_key(|(k, _)| *k);
    for (k, v) in pairs {
        hasher.update(k.as_bytes());
        strip_values_to_hash(&mut hasher, v);
    }
    let mut field_pairs: Vec<_> = fields.iter().collect();
    field_pairs.sort_by_key(|(k, _)| *k);
    for (table_name, field_list) in field_pairs {
        hasher.update(table_name.as_bytes());
        let mut sorted = field_list.clone();
        sorted.sort();
        for f in &sorted {
            hasher.update(f.as_bytes());
        }
    }
    hex_encode(hasher.finalize().as_ref())
}

/// 从 JSON 过滤器中去除具体值，仅哈希结构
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    #[test]
    fn test_fingerprint() {
        let fields1: HashMap<String, Vec<String>> =
            HashMap::from([("users".into(), vec!["id".into()])]);
        let fields2: HashMap<String, Vec<String>> =
            HashMap::from([("users".into(), vec!["id".into()])]);
        let fields3: HashMap<String, Vec<String>> =
            HashMap::from([("users".into(), vec!["name".into()])]);
        let fp1 = fingerprint("select", "users", &Default::default(), &fields1);
        let fp2 = fingerprint("select", "users", &Default::default(), &fields2);
        let fp3 = fingerprint("select", "users", &Default::default(), &fields3);
        assert_eq!(fp1, fp2);
        assert_ne!(fp1, fp3);
    }

    #[test]
    fn test_fingerprint_order_insensitive() {
        let mut f1 = HashMap::new();
        f1.insert("age".into(), json!(25));
        f1.insert("name".into(), json!("alice"));
        let mut f2 = HashMap::new();
        f2.insert("name".into(), json!("alice"));
        f2.insert("age".into(), json!(25));
        assert_eq!(
            fingerprint("select", "users", &f1, &HashMap::new()),
            fingerprint("select", "users", &f2, &HashMap::new())
        );
    }

    #[test]
    fn test_fingerprint_different_values() {
        let mut f1 = HashMap::new();
        f1.insert("status".into(), json!("active"));
        let mut f2 = HashMap::new();
        f2.insert("status".into(), json!("inactive"));
        assert_ne!(
            fingerprint("select", "users", &f1, &HashMap::new()),
            fingerprint("select", "users", &f2, &HashMap::new())
        );
    }

    #[test]
    fn test_fingerprint_deterministic() {
        let fp1 = fingerprint("select", "users", &HashMap::new(), &HashMap::new());
        let fp2 = fingerprint("select", "users", &HashMap::new(), &HashMap::new());
        assert_eq!(fp1, fp2);
        assert_eq!(fp1.len(), 64);
    }

    #[test]
    fn test_hex_encode() {
        assert_eq!(hex_encode(&[0x00, 0x0a, 0xff, 0xab]), "000affab");
        assert_eq!(hex_encode(&[]), "");
        assert_eq!(hex_encode(&[0xff]), "ff");
    }

    #[test]
    fn test_pattern_same_structure_different_values() {
        let mut f1 = HashMap::new();
        f1.insert("users".into(), json!({"name": "Alice", "age": {"$gt": 25}}));
        let mut f2 = HashMap::new();
        f2.insert("users".into(), json!({"name": "Bob", "age": {"$gt": 50}}));
        assert_eq!(
            pattern_fingerprint("select", "users", &f1, &HashMap::new()),
            pattern_fingerprint("select", "users", &f2, &HashMap::new())
        );
    }

    #[test]
    fn test_pattern_different_structure() {
        let mut f1 = HashMap::new();
        f1.insert("users".into(), json!({"name": "Alice"}));
        let mut f2 = HashMap::new();
        f2.insert("users".into(), json!({"name": "Alice", "age": {"$gt": 25}}));
        assert_ne!(
            pattern_fingerprint("select", "users", &f1, &HashMap::new()),
            pattern_fingerprint("select", "users", &f2, &HashMap::new())
        );
    }

    #[test]
    fn test_pattern_different_operator() {
        let mut f1 = HashMap::new();
        f1.insert("users".into(), json!({"age": {"$gt": 25}}));
        let mut f2 = HashMap::new();
        f2.insert("users".into(), json!({"age": {"$lt": 25}}));
        assert_ne!(
            pattern_fingerprint("select", "users", &f1, &HashMap::new()),
            pattern_fingerprint("select", "users", &f2, &HashMap::new())
        );
    }

    #[test]
    fn test_pattern_vs_value_fingerprint() {
        let mut f1 = HashMap::new();
        f1.insert("users".into(), json!({"name": "Alice"}));
        let mut f2 = HashMap::new();
        f2.insert("users".into(), json!({"name": "Bob"}));
        assert_eq!(
            pattern_fingerprint("select", "users", &f1, &HashMap::new()),
            pattern_fingerprint("select", "users", &f2, &HashMap::new())
        );
        assert_ne!(
            fingerprint("select", "users", &f1, &HashMap::new()),
            fingerprint("select", "users", &f2, &HashMap::new())
        );
    }

    #[test]
    fn test_pattern_fingerprint_deterministic() {
        let mut f = HashMap::new();
        f.insert("users".into(), json!({"name": "X", "age": {"$gte": 18}}));
        let fp1 = pattern_fingerprint("select", "users", &f, &HashMap::new());
        let fp2 = pattern_fingerprint("select", "users", &f, &HashMap::new());
        assert_eq!(fp1, fp2);
        assert_eq!(fp1.len(), 64);
    }
}
