//! 澶嶅悎鏌ヨ杈呭姪鍑芥暟
//!
//! 浠?compound.rs 涓彁鍙栫殑鏉′欢瑙ｆ瀽涓庡尮閰嶈緟鍔╂柟娉曘€?
use crate::protocol::FilterOp;
use crate::storage::pks_backend::Row;
use serde_json::Value;
use std::collections::HashMap;

/// 浠庡鍚堟潯浠跺€间腑瑙ｆ瀽鏉′欢鍒楄〃锛堢敤浜?Row 绾у尮閰嶏級
pub fn parse_compound_conditions(
    value: &Value,
    table: &str,
) -> Vec<(String, FilterOp)> {
    let mut conditions = Vec::new();
    if let Some(obj) = value.as_object() {
        for (key, val) in obj {
            let field_name = if key.contains('.') {
                let parts: Vec<&str> = key.splitn(2, '.').collect();
                if parts[0] == table {
                    parts[1].to_string()
                } else {
                    continue;
                }
            } else {
                key.clone()
            };
            conditions.push((field_name, crate::protocol::parse_filter(key, val)));
        }
    }
    conditions
}

/// 浠庡鍚堟潯浠跺€间腑瑙ｆ瀽鏉′欢鍒楄〃锛堢敤浜?HashMap<String, Value> 琛屽尮閰嶏級
pub fn parse_compound_conditions_from_value(value: &Value) -> Vec<(String, FilterOp)> {
    let mut conditions = Vec::new();
    if let Some(obj) = value.as_object() {
        for (key, val) in obj {
            let field_name = key.clone();
            conditions.push((field_name, crate::protocol::parse_filter(key, val)));
        }
    }
    conditions
}

/// 妫€鏌?Row 鏄惁鍖归厤鏉′欢鍒楄〃锛圓ND 璇箟锛氬叏閮ㄦ弧瓒筹級
pub fn row_matches_conditions(
    row: &Row,
    conditions: &[(String, FilterOp)],
) -> bool {
    conditions.iter().all(|(field, op)| {
        let val = match row.get(field) {
            Some(v) => v.to_json_value(),
            None => return false,
        };
        value_matches_filter_op(&val, op)
    })
}

/// 妫€鏌?HashMap<String, Value> 琛屾槸鍚﹀尮閰嶆潯浠跺垪琛紙AND 璇箟锛?pub fn data_row_matches_conditions(
    row: &HashMap<String, Value>,
    conditions: &[(String, FilterOp)],
) -> bool {
    conditions.iter().all(|(field, op)| {
        let val = match row.get(field) {
            Some(v) => v.clone(),
            None => return false,
        };
        value_matches_filter_op(&val, op)
    })
}

/// 閫氱敤 FilterOp 鍖归厤
pub fn value_matches_filter_op(val: &Value, op: &FilterOp) -> bool {
    match op {
        FilterOp::Eq(expected) => val == expected,
        FilterOp::Ne(expected) => val != expected,
        FilterOp::Gt(n) => val.as_f64().map_or(false, |v| v > *n),
        FilterOp::Gte(n) => val.as_f64().map_or(false, |v| v >= *n),
        FilterOp::Lt(n) => val.as_f64().map_or(false, |v| v < *n),
        FilterOp::Lte(n) => val.as_f64().map_or(false, |v| v <= *n),
        FilterOp::In(values) => values.contains(val),
        FilterOp::Nin(values) => !values.contains(val),
        FilterOp::Like(pattern) => {
            let s = val.as_str().unwrap_or("");
            // A82: 鍏堣浆涔夋鍒欏厓瀛楃锛屽啀杞崲 SQL 閫氶厤绗︼紙%, _锛?            let regex_pattern = like_to_regex(pattern);
            regex::Regex::new(&regex_pattern)
                .map_or(false, |re| re.is_match(s))
        }
        FilterOp::NotLike(pattern) => {
            let s = val.as_str().unwrap_or("");
            let regex_pattern = like_to_regex(pattern);
            regex::Regex::new(&regex_pattern)
                .map_or(true, |re| !re.is_match(s))
        }
        FilterOp::IsNull(is_null) => {
            if *is_null { val.is_null() } else { !val.is_null() }
        }
        FilterOp::Exists(exists) => {
            if *exists { !val.is_null() } else { val.is_null() }
        }
        FilterOp::Regex(pattern) => regex::Regex::new(pattern)
            .map_or(false, |re| val.as_str().map_or(false, |s| re.is_match(s))),
        FilterOp::Between(lo, hi) => val.as_f64().map_or(false, |v| v >= *lo && v <= *hi),
        _ => false,  // A83: 鏈瘑鍒殑 FilterOp 榛樿涓嶅尮閰嶏紙瀹夊叏榛樿鍊硷級
    }
}

/// A82: 灏?SQL LIKE 妯″紡杞崲涓哄畨鍏ㄧ殑姝ｅ垯琛ㄨ揪寮?///
/// 鍏堣浆涔夋墍鏈夋鍒欏厓瀛楃锛屽啀灏?SQL 閫氶厤绗︼紙% 鈫?.*, _ 鈫?.锛夎浆鎹€?/// 杩欐牱鍖呭惈 `.`銆乣*`銆乣+` 绛夊瓧绗︾殑鐢ㄦ埛鏁版嵁涓嶄細琚瑙ｆ瀽涓烘鍒欏厓瀛楃銆?fn like_to_regex(pattern: &str) -> String {
    let escaped: String = pattern
        .chars()
        .map(|c| match c {
            '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' | '\\' | '|' => {
                format!("\\{}", c)
            }
            '%' => ".*".to_string(),
            '_' => ".".to_string(),
            _ => c.to_string(),
        })
        .collect();
    format!("^{}$", escaped)
}
