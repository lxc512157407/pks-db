//! C-2 存储层 JSON 键 GIN：探测规格 + 键空间规范化（建/查两侧单一实现）。
//!
//! 建侧（`pks-storage` block_gin）与查侧（`pks-datafusion` 探测解析）共用
//! [`gin_canonical_key`]，保证 GIN posting 的键与查询探测键字面一致——
//! 这是剪枝正确性的根基：候选集只许多不许少（多查 FilterExec 兜底，
//! 少查 = 静默丢行）。

use serde_json::Value as JsonValue;

/// JSON 键 GIN 扫描探测规格（识别层 → LazyChunkStream）。
///
/// 语义：本扫描中列 `column` 须满足"键空间中含 `keys` 中任一/全部键"，
/// 不满足的行**必假**（可安全剪掉）；满足的行未必真（FilterExec 兜底）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GinProbe {
    /// 探测列名（实体字段名）。
    pub column: String,
    /// 探测键（已按 [`gin_canonical_key`] 规范化）。
    pub keys: Vec<String>,
    /// `true` = 全键命中（`?&` / `@>` 交集语义）；`false` = 任一键（`?|`）。
    pub all: bool,
}

/// GIN 键空间规范化：一行 JSON 值 → 它在 posting 键空间中的键串集合。
///
/// 与 PG jsonb GIN jsonb_ops 的 keyspace 对齐思路（对象键 + 数组/标量
/// 字符串成员同键空间），叠加本引擎 UDF 语义（`json_has_key` / 
/// `json_deep_contains`）的**必要条件**无漏覆盖：
/// - 对象 → 各 top-level 键（`?` 键存在 / `@>` 对象包含的必要条件）；
/// - 数组 → 各元素：字符串裸内容 / 数值走 f64 文本（25 与 25.0 同键，
///   对齐数值域等值）/ 布尔与 null 字面串；嵌套数组递归下钻（深包含
///   `(Array,scalar)` 递归语义的必要条件）+ 嵌套数组自身紧凑串；
/// - 字符串标量 → 裸内容（`? 'k'` 命中标量行 / `@> '["k"]'` 命中）；
/// - 数值/布尔/null 标量 → 自身规范串（`@> '[25]'` 命中标量行 25）。
pub fn gin_canonical_key(v: &JsonValue) -> String {
    match v {
        JsonValue::String(s) => s.clone(),
        JsonValue::Number(n) => gin_number_key(n),
        JsonValue::Bool(b) => b.to_string(),
        JsonValue::Null => "null".to_string(),
        JsonValue::Object(_) | JsonValue::Array(_) => {
            serde_json::to_string(v).unwrap_or_else(|_| v.to_string())
        }
    }
}

/// 数值键：f64 域文本（`json_deep_contains` 数值统一 numeric——25 == 25.0，
/// serde 整数/浮点表示不等会假阴；`format!("{}", 25.0f64)` = "25" 两表示同键）。
fn gin_number_key(n: &serde_json::Number) -> String {
    match n.as_f64() {
        Some(f) if f.is_finite() => format!("{f}"),
        _ => n.to_string(), // 非有限/超精：退 serde 文本（保守，宁多勿漏由调用方兜底）
    }
}

/// 行值 → GIN 键集合（建侧单一入口；`keys` 顺序不敏感，消费方用集合语义）。
///
/// `walk` 递归只下钻嵌套数组（深包含递归必要条件）；嵌套对象不下钻——
/// 对象元素对任何标量探测恒 false（UDF 等值语义），探测对象包含的必要
/// 条件只落在容器为对象时的 top-level 键上。
pub fn gin_keys_for_row(v: &JsonValue, out: &mut Vec<String>) {
    match v {
        JsonValue::Object(map) => {
            for k in map.keys() {
                out.push(k.clone());
            }
        }
        JsonValue::Array(items) => {
            for e in items {
                match e {
                    JsonValue::Array(_) => {
                        out.push(gin_canonical_key(e));
                        gin_keys_for_row(e, out); // 递归下钻嵌套数组
                    }
                    _ => out.push(gin_canonical_key(e)),
                }
            }
        }
        _ => out.push(gin_canonical_key(v)), // 标量行：自身即键
    }
}

/// `CompactValue` → GIN 键集合（尾块/热区行级剪枝用；与建侧同键空间）。
///
/// 返回 `false` = **无法判定**（值形态不在 GIN 服务面：非 JSON 文本 /
/// 解析失败 / 数值标量等）——调用方须**保留该行**（方向安全：多查不少查）。
/// 判定成功（`true`）时 `out` 装入该行的键集合，调用方按 probe 的
/// all/any 语义与 `out` 求交/求并做必要条件剪枝。
pub fn gin_keys_for_compact(v: &crate::value::CompactValue, out: &mut Vec<String>) -> bool {
    use crate::value::CompactValue;
    match v {
        CompactValue::Json(jv) => {
            gin_keys_for_row(jv, out);
            true
        }
        CompactValue::String(s) => compact_text_keys(s, out),
        CompactValue::SmallStr(s) => compact_text_keys(s.as_str(), out),
        // 数值/布尔/null 标量：JSON 键服务面之外 → 无法判定（保留行）
        _ => false,
    }
}

/// JSON 文本 → 键集合：解析成功走 `gin_keys_for_row`；解析失败 = 无法判定
/// （保守保留行——裸串也可能是被截断/转义过的 JSON，宁多查不少查）。
fn compact_text_keys(s: &str, out: &mut Vec<String>) -> bool {
    match serde_json::from_str::<JsonValue>(s) {
        Ok(v) => {
            gin_keys_for_row(&v, out);
            true
        }
        Err(_) => false,
    }
}

/// 行级 GIN 必要条件判定（delta 尾块 / 热区行剪枝用）。
///
/// `true` = 该行**可能**命中谓词（保留）；`false` = 该行**必假**（可剪）。
///
/// 判定口径与块级 posting 候选集**逐字一致**（同一键空间
/// `gin_keys_for_row`）：
/// - `all = true`（`?&` / `@>`）：行键集须**含全部**探测键——等价于
///   posting 逐键求交；
/// - `all = false`（`?|`）：行键集须**含任一**探测键——等价于 posting 求并。
///
/// 值形态无法判定（非 JSON / 解析失败）→ 恒 `true`（保守保留，方向安全：
/// 多查不少查）。
pub fn gin_row_may_match(v: &crate::value::CompactValue, keys: &[String], all: bool) -> bool {
    if keys.is_empty() {
        return true; // 无探测键 = 无约束
    }
    let mut row_keys = Vec::new();
    if !gin_keys_for_compact(v, &mut row_keys) {
        return true; // 无法判定 → 保留
    }
    if all {
        keys.iter().all(|k| row_keys.iter().any(|rk| rk == k))
    } else {
        keys.iter().any(|k| row_keys.iter().any(|rk| rk == k))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_number_domain() {
        let a: JsonValue = serde_json::from_str("25").unwrap();
        let b: JsonValue = serde_json::from_str("25.0").unwrap();
        assert_eq!(gin_canonical_key(&a), gin_canonical_key(&b));
    }

    #[test]
    fn row_keys_object_top_level_only() {
        let v: JsonValue = serde_json::from_str(r#"{"a":1,"b":{"c":2}}"#).unwrap();
        let mut keys = Vec::new();
        gin_keys_for_row(&v, &mut keys);
        assert_eq!(keys, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn row_keys_array_flatten_nested() {
        let v: JsonValue = serde_json::from_str(r#"[1,"k",[2,"k"],{"a":1}]"#).unwrap();
        let mut keys = Vec::new();
        gin_keys_for_row(&v, &mut keys);
        assert_eq!(
            keys,
            vec![
                "1".to_string(),
                "k".to_string(),
                "[2,\"k\"]".to_string(),
                "2".to_string(),
                "k".to_string(), // 嵌套数组下钻（深包含必要条件）
                "{\"a\":1}".to_string(),
            ]
        );
    }

    #[test]
    fn row_scalar_self_key() {
        let v: JsonValue = serde_json::from_str("\"k\"").unwrap();
        let mut keys = Vec::new();
        gin_keys_for_row(&v, &mut keys);
        assert_eq!(keys, vec!["k".to_string()]);
    }
}
