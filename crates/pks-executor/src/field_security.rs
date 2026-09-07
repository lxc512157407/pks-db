/// 字段安全策略：隐藏（hidden）与脱敏（sensitive）
///
/// 两套独立机制：
/// - **hidden**: schema 标记 `hidden: true` 的字段完全不回显（如 password、token）
/// - **sensitive**: schema 标记 `sensitive: true` 的字段返回掩码值（如 phone `138****5678`）
///
/// 请求层 `req.sensitive: Vec<String>` 作为额外的动态隐藏列表（按字段名过滤移除），
/// 与 schema 层的 hidden 合并生效。
///
/// 安全修复：所有字段名匹配使用 NFC 规范化，防止 Unicode 同形字/组合字符绕过。
/// 攻击者可用 NFD 编码的 "café"（e+U+0301）绕过 NFC 编码的 "café"（U+00E9）的 hidden 标记。
use std::collections::HashSet;

use dashmap::DashMap;
use serde_json::Value;

use crate::entity::EntityDef;

/// 将字符串规范化为 NFC 形式（消除 Unicode 组合字符/预编码字符差异）
fn normalize_field_name(s: &str) -> String {
    // unicode-normalization crate 提供的 NFC 规范化
    // 消除 NFC "é"(U+00E9) 与 NFD "e+́"(U+0065+U+0301) 的差异
    use unicode_normalization::UnicodeNormalization;
    s.nfc().collect()
}

/// 对字符串值执行智能掩码
///
/// 规则：
/// - 手机号（11 位数字）：`138****5678`
/// - 身份证（18 位）：`110101****1234`
/// - 邮箱（含 @）：`z****@example.com`
/// - 其他字符串：保留首尾各 1 字符，中间用 `****` 替代
/// - 长度 ≤ 2 的字符串：全部替换为 `****`
pub fn mask_value(val: &Value) -> Value {
    match val {
        Value::String(s) => Value::String(mask_str(s)),
        // 非字符串类型不做掩码（数字/布尔等通常不涉及隐私）
        other => other.clone(),
    }
}

fn mask_str(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    // 手机号：11 位纯数字
    if chars.len() == 11 && chars.iter().all(|c| c.is_ascii_digit()) {
        // len==11 已保证 3..7 与 7.. 均在界内；get 切片失败时退化为空段（脱敏不 panic）
        let prefix: String = chars.get(..3).unwrap_or(&[]).iter().collect();
        let suffix: String = chars.get(7..).unwrap_or(&[]).iter().collect();
        return format!("{}****{}", prefix, suffix);
    }
    // 身份证：18 位（最后一位可能是 X）
    if chars.len() == 18 && chars.get(..17).unwrap_or(&[]).iter().all(|c| c.is_ascii_digit()) {
        let prefix: String = chars.get(..6).unwrap_or(&[]).iter().collect();
        let suffix: String = chars.get(14..).unwrap_or(&[]).iter().collect();
        return format!("{}****{}", prefix, suffix);
    }
    // 邮箱
    if let Some(at) = s.find('@') {
        let (local, domain) = s.split_at(at);
        // domain 至少要有一个字符才视为有效邮箱
        if domain.len() <= 1 {
            // 无有效 domain，走通用掩码
            if local.chars().count() <= 2 {
                return "****".to_string();
            }
            let chars: Vec<char> = local.chars().collect();
            // count > 2 已保证首尾存在；first/last 兜底 '*' 防御分支被改
            let first = chars.first().copied().unwrap_or('*');
            let last = chars.last().copied().unwrap_or('*');
            return format!("{}****{}", first, last);
        }
        if local.chars().count() <= 1 {
            return format!("*{}", domain);
        }
        // 使用 char 边界安全切片，避免 UTF-8 panic。
        // chars().count() > 1 已保证 local 非空，next() 必为 Some——写成
        // unwrap_or 兜底以防上游分支被改后空串直达此处（脱敏不该 panic）。
        let first_char = local.chars().next().unwrap_or('*');
        return format!("{}****{}", first_char, domain);
    }
    // 通用：保留首尾各 1 字符（使用 char 操作避免 UTF-8 panic）
    if chars.len() <= 2 {
        return "****".to_string();
    }
    let first = chars.first().copied().unwrap_or('*');
    let last = chars.last().copied().unwrap_or('*');
    format!("{}****{}", first, last)
}

/// 构建字段安全策略（从 entity schema + 请求层参数合并）
pub struct FieldSecurity {
    /// 完全隐藏的字段名（schema hidden + 请求层 sensitive）
    hidden: HashSet<String>,
    /// 需要脱敏掩码的字段名（schema sensitive）
    sensitive: HashSet<String>,
}

impl FieldSecurity {
    /// 从表名和请求层 sensitive 列表构建策略
    ///
    /// 接收实例级 `entity_graph` 以查找 schema（Plan 4 P4.R1：替代全局 ENTITY_GRAPH）。
    pub fn from_table(
        table: &str,
        req_sensitive: &[String],
        entity_graph: &DashMap<String, EntityDef>,
    ) -> Self {
        let mut hidden = HashSet::new();
        let mut sensitive = HashSet::new();

        if let Some(entity) = entity_graph.get(table) {
            for f in &entity.fields {
                if f.hidden {
                    hidden.insert(normalize_field_name(&f.name));
                }
                if f.sensitive {
                    sensitive.insert(normalize_field_name(&f.name));
                }
            }
        }

        // 请求层 sensitive 列表 → 额外隐藏（同样规范化）
        for s in req_sensitive {
            hidden.insert(normalize_field_name(s));
        }

        Self { hidden, sensitive }
    }

    /// 字段是否应被完全隐藏（NFC 规范化后匹配）
    pub fn is_hidden(&self, field: &str) -> bool {
        self.hidden.contains(&normalize_field_name(field))
    }

    /// 字段是否应被脱敏掩码（NFC 规范化后匹配）
    pub fn is_sensitive(&self, field: &str) -> bool {
        self.sensitive.contains(&normalize_field_name(field))
    }

    /// 无任何安全策略（无需处理）
    pub fn is_empty(&self) -> bool {
        self.hidden.is_empty() && self.sensitive.is_empty()
    }

    /// 对单个字段值应用安全策略
    /// 返回 None 表示字段应被隐藏（过滤移除）
    /// 返回 Some(value) 表示字段保留（可能已掩码）
    pub fn apply(&self, field: &str, value: &Value) -> Option<Value> {
        if self.is_hidden(field) {
            return None;
        }
        if self.is_sensitive(field) {
            return Some(mask_value(value));
        }
        Some(value.clone())
    }
}
