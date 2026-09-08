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
        // b >> 4 与 b & 0x0f 恒 < 16 = HEX.len()，get 防御性访问，失败跳过该半字节
        if let Some(&hi) = HEX.get((b >> 4) as usize) {
            s.push(hi as char);
        }
        if let Some(&lo) = HEX.get((b & 0x0f) as usize) {
            s.push(lo as char);
        }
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
///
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
    hash_filters_and_fields(&mut hasher, filters, fields);
    hex_encode(hasher.finalize().as_ref())
}

/// 带主体隔离的请求指纹（🔴 缓存跨用户中毒修复）。
///
/// 结果缓存 fingerprint 若不含 principal，"同表同 filters 不同主体"会互相
/// 命中对方缓存（RLS/归属过滤后 alice 的 1 行结果被超管命中——数据面
/// 完全不同的两个查询共享一个键）。`subject` 参与哈希：
/// - 过滤模式下（owner/strict）传 `"{tenant}:{id}"`（与 owner 值同构）
/// - off 档/无主体传 `"_"`（共享键——保住嵌入式零开销与缓存命中率：
///   无行级过滤的部署，不同主体的同查询结果本就相同）
///
/// 🔴 P2 蜕变测试挖出的缓存串结果 bug：指纹原不含 order_by/pagination/
/// distinct，导致 DESC 查询命中 ASC 缓存返回升序数据、LIMIT/OFFSET 翻页
/// 查询命中未分页缓存返回全量行。三个输出语义维度必须全部参与哈希。
/// 8 个参数全部参与哈希（缺一即碰撞），不合并成 struct。
#[allow(clippy::too_many_arguments)]
pub fn fingerprint_for_subject(
    operation: &str,
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &HashMap<String, Vec<String>>,
    subject: &str,
    order_by: &[crate::protocol::OrderBy],
    pagination: Option<&crate::protocol::Pagination>,
    distinct: bool,
) -> String {
    let mut hasher = Sha256::new();
    hash_field(&mut hasher, operation.as_bytes());
    hash_field(&mut hasher, table.as_bytes());
    hash_field(&mut hasher, subject.as_bytes());
    hash_filters_and_fields(&mut hasher, filters, fields);
    // 排序：字段名 + 方向 + nulls 位次。顺序敏感（ORDER BY a,b ≠ ORDER BY b,a），
    // 按请求序哈希。nulls_first 必须入指纹（2026-09-08 DuckDB topn 语料实锤）：
    // 同 field+direction 但 NULLS FIRST/LAST 语义不同的查询曾共享缓存互吃结果。
    for order in order_by {
        hash_field(&mut hasher, order.field.as_bytes());
        let dir = if order.direction == crate::protocol::SortDirection::Desc {
            "desc"
        } else {
            "asc"
        };
        hash_field(&mut hasher, dir.as_bytes());
        let nulls = match order.nulls_first {
            Some(true) => "nf",
            Some(false) => "nl",
            None => "nd",
        };
        hash_field(&mut hasher, nulls.as_bytes());
    }
    // 分页：None 与 Some 也必须区分（无分页=全量，有分页=截断）
    if let Some(p) = pagination {
        hasher.update(1u8.to_le_bytes());
        hasher.update(p.limit.to_le_bytes());
        hasher.update(p.offset.to_le_bytes());
    } else {
        hasher.update(0u8.to_le_bytes());
    }
    hasher.update((distinct as u8).to_le_bytes());
    hex_encode(hasher.finalize().as_ref())
}

/// filters + fields 的公共哈希序列（fingerprint 两变体共用）。
fn hash_filters_and_fields(
    hasher: &mut Sha256,
    filters: &HashMap<String, Value>,
    fields: &HashMap<String, Vec<String>>,
) {
    let mut pairs: Vec<_> = filters.iter().collect();
    pairs.sort_by_key(|(k, _)| *k);
    for (k, v) in pairs {
        hash_field(hasher, k.as_bytes());
        hash_field(
            hasher,
            serde_json::to_string(v).unwrap_or_default().as_bytes(),
        );
    }
    let mut field_pairs: Vec<_> = fields.iter().collect();
    field_pairs.sort_by_key(|(k, _)| *k);
    for (table_name, field_list) in field_pairs {
        hash_field(hasher, table_name.as_bytes());
        let mut sorted = field_list.clone();
        sorted.sort();
        for f in &sorted {
            hash_field(hasher, f.as_bytes());
        }
    }
}

/// 缓存主体键：过滤模式（owner/strict）下不同 principal 的查询结果必须
/// 缓存隔离；off 档 / 无主体共享 `"_"`（结果本就与主体无关）。
pub fn cache_subject() -> String {
    use crate::auth::{RlsMode, principal_context};
    if crate::auth::rls_mode() == RlsMode::Off {
        return "_".into();
    }
    match principal_context::current() {
        Some(p) if !p.is_super_admin() => format!(
            "{}:{}",
            p.tenant_id.as_deref().unwrap_or("_"),
            p.id
        ),
        // 超管：无行级过滤视角共享一个键（超管之间结果相同）。
        _ => "_admin".into(),
    }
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
