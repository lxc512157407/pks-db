//! 复合查询辅助工具模块
//!
//! 提供条件解析、行匹配和 FilterOp 匹配等通用工具方法，
//! 供单表复合查询和 JOIN 复合查询共用。

use crate::executor::DsqpExecutor;
use crate::protocol::FilterOp;
use serde_json::Value;
use std::collections::HashMap;

impl DsqpExecutor {
    /// LIKE 模式 → 正则：% → .*，_ → .，其余字符逐一 regex-escape。
    /// （通配符本身不 escape，其余元字符 escape——两类字符分流是正确性关键）
    fn like_pattern_to_regex(pattern: &str) -> String {
        let mut out = String::with_capacity(pattern.len() * 2);
        for c in pattern.chars() {
            match c {
                '%' => out.push_str(".*"),
                '_' => out.push('.'),
                other => out.push_str(&regex::escape(&other.to_string())),
            }
        }
        out
    }

    /// 从复合条件值中解析条件列表（用于 Row 级匹配）
    #[doc(hidden)]
    pub fn parse_compound_conditions(value: &Value, table: &str) -> Vec<(String, FilterOp)> {
        let mut conditions = Vec::new();
        if let Some(obj) = value.as_object() {
            for (key, val) in obj {
                let field_name = if key.contains('.') {
                    let parts: Vec<&str> = key.splitn(2, '.').collect();
                    // splitn(2, '.') 含 '.' 时必产生 2 段；get 防御性访问，不足 2 段时跳过该键
                    match (parts.first(), parts.get(1)) {
                        (Some(&p0), Some(p1)) if p0 == table => p1.to_string(),
                        (Some(&p0), Some(_)) if p0 != table => continue,
                        _ => continue,
                    }
                } else {
                    key.clone()
                };
                conditions.push((field_name, crate::protocol::parse_filter(key, val)));
            }
        }
        conditions
    }

    /// 从复合条件值中解析条件列表（用于 HashMap<String, Value> 行匹配）
    #[doc(hidden)]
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

    /// 检查 Row 是否匹配条件列表（AND 语义：全部满足）
    ///
    /// 安全修复：遇到嵌套的逻辑运算符（$and/$or/$not/$nor 作为 FilterOp）时，
    /// 委托给 eval_logical_op 正确求值，而非走 value_matches_filter_op 的
    /// `_ => true` 默认分支（后者会跳过条件导致错误匹配）。
    #[doc(hidden)]
    pub fn row_matches_conditions(
        row: &crate::storage::pks_backend::Row,
        conditions: &[(String, FilterOp)],
    ) -> bool {
        conditions.iter().all(|(field, op)| {
            // 逻辑运算符：委托给 eval_logical_op（操作 row 内字段，不需 field 查找）
            match op {
                FilterOp::And(_) | FilterOp::Or(_) | FilterOp::Nor(_) | FilterOp::Not(_) => {
                    return crate::storage::pks_backend::utils::filter::eval_filter_op_logical(
                        row, op,
                    );
                }
                _ => {}
            }
            let val = match row.get(field) {
                Some(v) => v.to_json_value(),
                None => return false,
            };
            Self::value_matches_filter_op(&val, op)
        })
    }

    /// 检查 HashMap<String, Value> 行是否匹配条件列表（AND 语义）
    ///
    /// 🔴-18.1 修复：遇到嵌套的逻辑运算符（$and/$or/$not/$nor 作为 FilterOp）时，
    /// 委托给 eval_data_filter_op_logical 正确求值，而非走 value_matches_filter_op 的
    /// `_ => true` 默认分支（后者跳过条件导致每行都匹配）。
    #[doc(hidden)]
    pub fn data_row_matches_conditions(
        row: &HashMap<String, Value>,
        conditions: &[(String, FilterOp)],
    ) -> bool {
        conditions.iter().all(|(field, op)| {
            // 逻辑运算符：自身包含子条件，对整行求值
            match op {
                FilterOp::And(_) | FilterOp::Or(_) | FilterOp::Nor(_) | FilterOp::Not(_) => {
                    return Self::eval_data_filter_op_logical(row, op);
                }
                _ => {}
            }
            let val = match row.get(field) {
                Some(v) => v.clone(),
                None => return false,
            };
            Self::value_matches_filter_op(&val, op)
        })
    }

    /// 🔴-18.1：对 HashMap 行求值逻辑运算符（And/Or/Nor/Not）。
    /// 与 pks_backend::utils::filter::eval_filter_op_logical（接收 Row）对应，
    /// 此版本接收 HashMap<String, Value>。
    fn eval_data_filter_op_logical(row: &HashMap<String, Value>, op: &FilterOp) -> bool {
        match op {
            FilterOp::And(branches) => branches
                .iter()
                .all(|conds| Self::data_row_matches_conditions(row, conds)),
            FilterOp::Or(branches) => branches
                .iter()
                .any(|conds| Self::data_row_matches_conditions(row, conds)),
            FilterOp::Nor(branches) => !branches
                .iter()
                .any(|conds| Self::data_row_matches_conditions(row, conds)),
            FilterOp::Not(conds) => !Self::data_row_matches_conditions(row, conds),
            _ => true,
        }
    }

    /// decimal 安全：把行值（可能是 decimal 归一的 canonical 字符串，如
    /// `"0.25"`）解析为 f64 用于数值比较；原生 JSON 数值直接透传。
    /// 非数值字符串或非有限值返回 None（fail-closed，不误放行）。
    fn json_val_as_f64(val: &Value) -> Option<f64> {
        if let Some(f) = val.as_f64() {
            return Some(f);
        }
        if let Some(s) = val.as_str() {
            if let Ok(f) = s.parse::<f64>() {
                if f.is_finite() {
                    return Some(f);
                }
            }
        }
        None
    }

    /// decimal 安全等值：行值若是数值型字符串（decimal 归一形态）而期望是 JSON
    /// 数值字面量（SQL 数值常量），做数值比较；其余情况退回精确 JSON 相等。
    /// 仅当 `val` 为数值型字符串时才放宽 `==`，避免污染字符串/布尔列语义。
    fn json_eq_decimal_aware(val: &Value, expected: &Value) -> bool {
        if val == expected {
            return true;
        }
        if let Some(s) = val.as_str() {
            if let Ok(f) = s.parse::<f64>() {
                if f.is_finite() {
                    if let Some(ef) = expected.as_f64() {
                        return f == ef;
                    }
                }
            }
        }
        false
    }

    /// decimal 安全成员关系（IN/NIN）：行值是数值型字符串时，与集合中的 JSON
    /// 数值成员做数值比对，否则退回精确包含。
    fn json_in_decimal_aware(val: &Value, values: &[Value]) -> bool {
        if values.contains(val) {
            return true;
        }
        if let Some(s) = val.as_str() {
            if let Ok(f) = s.parse::<f64>() {
                if f.is_finite() {
                    return values
                        .iter()
                        .any(|v| v.as_f64().is_some_and(|ef| ef == f));
                }
            }
        }
        false
    }

    /// 通用 FilterOp 匹配
    #[doc(hidden)]
    pub fn value_matches_filter_op(val: &Value, op: &FilterOp) -> bool {
        match op {
            FilterOp::Eq(expected) => Self::json_eq_decimal_aware(val, expected),
            // SQL 三值逻辑（plan66 S10 差分 decimal 族实锤）：NULL <> x =
            // UNKNOWN → 行排除；原 `val != expected` 对 NULL 恒 true（fail-open）。
            // decimal 安全：行值若为数值型字符串则与期望做数值比较。
            FilterOp::Ne(expected) => {
                !val.is_null() && Self::json_eq_decimal_aware(val, expected)
            }
            FilterOp::Gt(n) => Self::json_val_as_f64(val).is_some_and(|v| v > *n),
            FilterOp::Gte(n) => Self::json_val_as_f64(val).is_some_and(|v| v >= *n),
            FilterOp::Lt(n) => Self::json_val_as_f64(val).is_some_and(|v| v < *n),
            FilterOp::Lte(n) => Self::json_val_as_f64(val).is_some_and(|v| v <= *n),
            // 字符串范围（plan66 S9）：字典序；非字符串行值恒 false（fail-closed）。
            FilterOp::StrGt(b) => val.as_str().is_some_and(|s| s > b.as_str()),
            FilterOp::StrGte(b) => val.as_str().is_some_and(|s| s >= b.as_str()),
            FilterOp::StrLt(b) => val.as_str().is_some_and(|s| s < b.as_str()),
            FilterOp::StrLte(b) => val.as_str().is_some_and(|s| s <= b.as_str()),
            FilterOp::StrBetween(lo, hi) => val
                .as_str()
                .is_some_and(|s| s >= lo.as_str() && s <= hi.as_str()),
            FilterOp::In(values) => Self::json_in_decimal_aware(val, values),
            FilterOp::Nin(values) => !Self::json_in_decimal_aware(val, values),
            FilterOp::Like(pattern) => {
                let s = val.as_str().unwrap_or("");
                // H76 修复：先转义正则元字符，再转换 LIKE 通配符，防止 ReDoS。
                // bug 修复：不能 regex::escape 后再 replace('_', ".")——escape 会把
                // _ 转义为 \_，replace 后变成 \.（字面量点），_ 通配符静默失效
                // （与主路径 wildcard_match 的 SQL 语义不一致，测试实锤）。
                // 正确顺序：逐字符处理，%/_ 是通配符不转义，其余字符才 escape。
                let regex_pattern = Self::like_pattern_to_regex(pattern);
                regex::Regex::new(&format!("^{}$", regex_pattern)).is_ok_and(|re| re.is_match(s))
            }
            FilterOp::NotLike(pattern) => {
                let s = val.as_str().unwrap_or("");
                let regex_pattern = Self::like_pattern_to_regex(pattern);
                regex::Regex::new(&format!("^{}$", regex_pattern))
                    .map_or(true, |re| !re.is_match(s))
            }
            FilterOp::ILike(pattern) => {
                let s = val.as_str().unwrap_or("");
                let regex_pattern = Self::like_pattern_to_regex(pattern);
                // 大小写无关：归一为小写后再匹配（ILike 语义）。
                let ci = format!("^{}$", regex_pattern).to_lowercase();
                regex::Regex::new(&ci).is_ok_and(|re| re.is_match(&s.to_lowercase()))
            }
            FilterOp::NotILike(pattern) => {
                let s = val.as_str().unwrap_or("");
                let regex_pattern = Self::like_pattern_to_regex(pattern);
                let ci = format!("^{}$", regex_pattern).to_lowercase();
                regex::Regex::new(&ci).map_or(true, |re| !re.is_match(&s.to_lowercase()))
            }
            FilterOp::IsNull(is_null) => {
                if *is_null {
                    val.is_null()
                } else {
                    !val.is_null()
                }
            }
            FilterOp::Exists(exists) => {
                if *exists {
                    !val.is_null()
                } else {
                    val.is_null()
                }
            }
            // ReDoS 修复：使用统一的线程级 regex 缓存，避免每行重新编译
            // （compound/JOIN 路径此前未覆盖，每次 eval 都重新 Regex::new）。
            // 超长/无效模式返回 None → 视为不匹配。
            FilterOp::Regex(pattern) => {
                crate::storage::pks_backend::utils::filter::get_or_compile_regex(pattern)
                    .is_some_and(|re| val.as_str().is_some_and(|s| re.is_match(s)))
            }
            FilterOp::Between(lo, hi) => {
                Self::json_val_as_f64(val).is_some_and(|v| v >= *lo && v <= *hi)
            }
            // 同值多算子 AND（如 {"$gte":36,"$lt":48}）：对同一值逐个求值。
            // SLT commute 实锤修复（2026-09-04）：此前多算子被静默丢弃只应用第一个。
            FilterOp::AllOf(ops) => ops.iter().all(|op| Self::value_matches_filter_op(val, op)),
            FilterOp::Contains(substr) => {
                // B15: 字符串子串匹配 + 数组元素包含
                if let Some(s) = val.as_str() {
                    s.contains(substr.as_str())
                } else if let Some(arr) = val.as_array() {
                    arr.iter().any(|item| {
                        item.as_str().is_some_and(|s| s == substr.as_str())
                            || item == &serde_json::Value::String(substr.clone())
                    })
                } else {
                    false
                }
            }
            _ => true,
        }
    }
}

#[cfg(test)]
mod filter_op_semantics_tests {
    use super::*;
    use serde_json::json;

    /// 基础比较算子全矩阵
    #[test]
    fn comparison_operators_matrix() {
        let v = json!(10);
        assert!(DsqpExecutor::value_matches_filter_op(&v, &FilterOp::Eq(json!(10))));
        assert!(!DsqpExecutor::value_matches_filter_op(&v, &FilterOp::Eq(json!(9))));
        assert!(DsqpExecutor::value_matches_filter_op(&v, &FilterOp::Ne(json!(9))));
        assert!(DsqpExecutor::value_matches_filter_op(&v, &FilterOp::Gt(9.0)));
        assert!(!DsqpExecutor::value_matches_filter_op(&v, &FilterOp::Gt(10.0)));
        assert!(DsqpExecutor::value_matches_filter_op(&v, &FilterOp::Gte(10.0)));
        assert!(DsqpExecutor::value_matches_filter_op(&v, &FilterOp::Lt(11.0)));
        assert!(DsqpExecutor::value_matches_filter_op(&v, &FilterOp::Lte(10.0)));
        assert!(DsqpExecutor::value_matches_filter_op(&v, &FilterOp::Between(5.0, 15.0)));
        assert!(!DsqpExecutor::value_matches_filter_op(&v, &FilterOp::Between(11.0, 20.0)));
    }

    /// In / Nin
    #[test]
    fn in_and_nin() {
        let v = json!("b");
        let set = vec![json!("a"), json!("b")];
        assert!(DsqpExecutor::value_matches_filter_op(&v, &FilterOp::In(set.clone())));
        assert!(!DsqpExecutor::value_matches_filter_op(&json!("z"), &FilterOp::In(set.clone())));
        assert!(DsqpExecutor::value_matches_filter_op(&json!("z"), &FilterOp::Nin(set)));
    }

    /// 字符串范围（plan66 S9）：字典序比较 + 非字符串值 fail-closed。
    #[test]
    fn str_range_operators_lexicographic() {        let v = json!("1996-02-29");
        assert!(DsqpExecutor::value_matches_filter_op(
            &v, &FilterOp::StrLt("1996-03-01".into())));
        assert!(!DsqpExecutor::value_matches_filter_op(
            &v, &FilterOp::StrLt("1996-02-29".into())));
        assert!(DsqpExecutor::value_matches_filter_op(
            &v, &FilterOp::StrLte("1996-02-29".into())));
        assert!(DsqpExecutor::value_matches_filter_op(
            &v, &FilterOp::StrGt("1996-02-28".into())));
        assert!(DsqpExecutor::value_matches_filter_op(
            &v, &FilterOp::StrGte("1996-02-29".into())));
        assert!(DsqpExecutor::value_matches_filter_op(
            &v, &FilterOp::StrBetween("1996-01-01".into(), "1996-12-31".into())));
        assert!(!DsqpExecutor::value_matches_filter_op(
            &v, &FilterOp::StrBetween("1997-01-01".into(), "1997-12-31".into())));
        // 非字符串值恒 false（fail-closed，不放行 NULL/数值/容器行）
        assert!(!DsqpExecutor::value_matches_filter_op(&json!(5), &FilterOp::StrLt("z".into())));
        assert!(!DsqpExecutor::value_matches_filter_op(
            &serde_json::Value::Null, &FilterOp::StrLte("z".into())));
        assert!(!DsqpExecutor::value_matches_filter_op(&json!([1]), &FilterOp::StrGt("".into())));
    }

    /// $and 分支交集语义（plan66 S9：同字段互斥等值 → 顶层 `$and` 包裹，
    /// 如 `f1 = TRUE AND f1 = FALSE` —— 恒假谓词，A 侧仍走 DSQP）。
    #[test]
    fn and_branches_intersection() {
        let mut row = HashMap::new();
        row.insert("f1".to_string(), json!(true));
        let contradictory = FilterOp::And(vec![
            vec![("f1".to_string(), FilterOp::Eq(json!(true)))],
            vec![("f1".to_string(), FilterOp::Eq(json!(false)))],
        ]);
        assert!(!DsqpExecutor::data_row_matches_conditions(
            &row,
            &[("f1".to_string(), contradictory)]
        ));
        let consistent = FilterOp::And(vec![
            vec![("f1".to_string(), FilterOp::Eq(json!(true)))],
            vec![("f1".to_string(), FilterOp::Exists(true))],
        ]);
        assert!(DsqpExecutor::data_row_matches_conditions(
            &row,
            &[("f1".to_string(), consistent)]
        ));
    }

    /// Like/NotLike 通配符（% 任意串 / _ 恰好 1 字符，SQL 标准语义）
    #[test]
    fn like_wildcards_and_notlike() {
        let v = json!("hello_world");
        assert!(DsqpExecutor::value_matches_filter_op(&v, &FilterOp::Like("hello%".into())));
        // _ 恰好代 1 字符：hello_orld 匹配 helloXorld，不匹配 hello_world（差 2 字符）；
        // hello__orld 双下划线才匹配。旧 bug（escape 顺序错）下 _ 变字面量点，
        // hello_orld 连 hello.orld 都只匹配字面量——三种形态一次锁死。
        assert!(DsqpExecutor::value_matches_filter_op(
            &json!("helloxorld"), &FilterOp::Like("hello_orld".into()),
        ));
        assert!(!DsqpExecutor::value_matches_filter_op(&v, &FilterOp::Like("hello_orld".into())));
        assert!(DsqpExecutor::value_matches_filter_op(&v, &FilterOp::Like("hello__orld".into())));
        assert!(!DsqpExecutor::value_matches_filter_op(&v, &FilterOp::Like("hello_orld!".into())));
        assert!(DsqpExecutor::value_matches_filter_op(&v, &FilterOp::NotLike("xyz%".into())));
        // 非字符串值：Like 走 as_str().unwrap_or("")，数字 5 匹配不上任何含字母模式
        assert!(!DsqpExecutor::value_matches_filter_op(&json!(5), &FilterOp::Like("%abc%".into())));
    }

    /// IsNull / Exists 语义
    #[test]
    fn is_null_and_exists() {
        assert!(DsqpExecutor::value_matches_filter_op(&Value::Null, &FilterOp::IsNull(true)));
        assert!(DsqpExecutor::value_matches_filter_op(&json!(1), &FilterOp::IsNull(false)));
        assert!(DsqpExecutor::value_matches_filter_op(&json!(1), &FilterOp::Exists(true)));
        assert!(DsqpExecutor::value_matches_filter_op(&Value::Null, &FilterOp::Exists(false)));
    }

    /// Contains：字符串子串 + 数组元素
    #[test]
    fn contains_string_and_array() {
        assert!(DsqpExecutor::value_matches_filter_op(
            &json!("hello world"), &FilterOp::Contains("lo wo".into()),
        ));
        assert!(DsqpExecutor::value_matches_filter_op(
            &json!(["x", "y", "z"]), &FilterOp::Contains("y".into()),
        ));
        assert!(!DsqpExecutor::value_matches_filter_op(
            &json!(["x", "y"]), &FilterOp::Contains("w".into()),
        ));
        assert!(!DsqpExecutor::value_matches_filter_op(&json!(42), &FilterOp::Contains("4".into())));
    }

    /// AllOf：同值多算子 AND（SLT commute 修复回归——不得静默丢算子）
    #[test]
    fn all_of_applies_every_operator() {
        // 36 <= v < 48 两算子同时成立
        let ops = vec![FilterOp::Gte(36.0), FilterOp::Lt(48.0)];
        assert!(DsqpExecutor::value_matches_filter_op(&json!(40), &FilterOp::AllOf(ops.clone())));
        // 48 只满足 gte 不满足 lt → 整体 false（旧 bug：只应用第一个 → 误 true）
        assert!(!DsqpExecutor::value_matches_filter_op(&json!(48), &FilterOp::AllOf(ops)));
    }

    /// 🔴 decimal 安全回归（plan66 S10 差分 decimal 族）：decimal 列在行中被
    /// 归一成 canonical JSON 字符串（如 `"0.25"`），而 SQL 数值字面量是 JSON
    /// Number。`value_matches_filter_op` 此前用 `val == expected` 与
    /// `val.as_f64()`（对 String 变体恒 None）求值，导致所有 decimal 的 OR /
    /// NOT BETWEEN（→ 顶层 `$or`）返回 0 行。本测试锁死数值型字符串比较。
    #[test]
    fn decimal_as_string_comparison() {
        // Eq / Ne：字符串 decimal vs 数值字面量
        assert!(DsqpExecutor::value_matches_filter_op(
            &json!("0.25"),
            &FilterOp::Eq(json!(0.25))
        ));
        assert!(!DsqpExecutor::value_matches_filter_op(
            &json!("0.25"),
            &FilterOp::Eq(json!(0.26))
        ));
        assert!(DsqpExecutor::value_matches_filter_op(
            &json!("0.25"),
            &FilterOp::Ne(json!(0.26))
        ));
        assert!(!DsqpExecutor::value_matches_filter_op(
            &json!("0.25"),
            &FilterOp::Ne(json!(0.25))
        ));
        // 非数值字符串不得被误判为数值相等
        assert!(!DsqpExecutor::value_matches_filter_op(
            &json!("abc"),
            &FilterOp::Eq(json!(0.25))
        ));
        // Gt / Gte / Lt / Lte：数值型字符串
        assert!(DsqpExecutor::value_matches_filter_op(
            &json!("10.00"),
            &FilterOp::Gt(9.0)
        ));
        assert!(DsqpExecutor::value_matches_filter_op(
            &json!("10.00"),
            &FilterOp::Gte(10.0)
        ));
        assert!(DsqpExecutor::value_matches_filter_op(
            &json!("2.50"),
            &FilterOp::Lt(3.0)
        ));
        assert!(DsqpExecutor::value_matches_filter_op(
            &json!("2.50"),
            &FilterOp::Lte(2.50)
        ));
        // Between：数值型字符串落在闭区间内
        assert!(DsqpExecutor::value_matches_filter_op(
            &json!("1.50"),
            &FilterOp::Between(0.25, 2.50)
        ));
        assert!(!DsqpExecutor::value_matches_filter_op(
            &json!("3.00"),
            &FilterOp::Between(0.25, 2.50)
        ));
        // NOT BETWEEN 语义（f1 < 0.25 OR f1 > 2.50）：1.00 不在外侧，3.00 在外侧
        assert!(!DsqpExecutor::value_matches_filter_op(
            &json!("1.00"),
            &FilterOp::Lt(0.25)
        ));
        assert!(DsqpExecutor::value_matches_filter_op(
            &json!("3.00"),
            &FilterOp::Gt(2.50)
        ));
        // In / Nin：数值型字符串命中数值集合
        let set = vec![json!(0.25), json!(10.00)];
        assert!(DsqpExecutor::value_matches_filter_op(
            &json!("0.25"),
            &FilterOp::In(set.clone())
        ));
        assert!(DsqpExecutor::value_matches_filter_op(
            &json!("10.00"),
            &FilterOp::In(set.clone())
        ));
        assert!(DsqpExecutor::value_matches_filter_op(
            &json!("5.00"),
            &FilterOp::Nin(set.clone())
        ));
        assert!(!DsqpExecutor::value_matches_filter_op(
            &json!("0.25"),
            &FilterOp::Nin(set.clone())
        ));
    }

    /// data_row_matches_conditions：AND 语义 + 缺字段 false
    #[test]
    fn data_row_and_semantics_and_missing_field() {
        let row = HashMap::from([
            ("age".to_string(), json!(30)),
            ("name".to_string(), json!("alice")),
        ]);
        let conds = vec![
            ("age".to_string(), FilterOp::Gt(18.0)),
            ("name".to_string(), FilterOp::Eq(json!("alice"))),
        ];
        assert!(DsqpExecutor::data_row_matches_conditions(&row, &conds));
        // 一条不满足 → false
        let conds2 = vec![
            ("age".to_string(), FilterOp::Gt(18.0)),
            ("name".to_string(), FilterOp::Eq(json!("bob"))),
        ];
        assert!(!DsqpExecutor::data_row_matches_conditions(&row, &conds2));
        // 缺字段 → false
        let conds3 = vec![("missing".to_string(), FilterOp::Exists(true))];
        assert!(!DsqpExecutor::data_row_matches_conditions(&row, &conds3));
    }

    /// 🔴-18.1 回归：嵌套逻辑算子正确求值（不得走 _ => true 跳过）
    #[test]
    fn nested_logical_operators_evaluate() {
        let row = HashMap::from([
            ("age".to_string(), json!(30)),
            ("dept".to_string(), json!("eng")),
        ]);
        // (age > 18) AND (dept == eng)
        let and_cond = FilterOp::And(vec![
            vec![("age".to_string(), FilterOp::Gt(18.0))],
            vec![("dept".to_string(), FilterOp::Eq(json!("eng")))],
        ]);
        assert!(DsqpExecutor::data_row_matches_conditions(
            &row, &[("ignore".to_string(), and_cond)],
        ));
        // (age > 100) OR (dept == eng) → true
        let or_cond = FilterOp::Or(vec![
            vec![("age".to_string(), FilterOp::Gt(100.0))],
            vec![("dept".to_string(), FilterOp::Eq(json!("eng")))],
        ]);
        assert!(DsqpExecutor::data_row_matches_conditions(
            &row, &[("x".to_string(), or_cond)],
        ));
        // NOT (age > 100) → true
        let not_cond = FilterOp::Not(vec![("age".to_string(), FilterOp::Gt(100.0))]);
        assert!(DsqpExecutor::data_row_matches_conditions(
            &row, &[("x".to_string(), not_cond)],
        ));
        // NOR：两分支都不成立 → true
        let nor_cond = FilterOp::Nor(vec![
            vec![("age".to_string(), FilterOp::Gt(100.0))],
            vec![("dept".to_string(), FilterOp::Eq(json!("sales")))],
        ]);
        assert!(DsqpExecutor::data_row_matches_conditions(
            &row, &[("x".to_string(), nor_cond)],
        ));
    }

    /// parse_compound_conditions：表前缀过滤 + 无前缀键保留
    #[test]
    fn parse_compound_conditions_table_prefix() {
        // key 带 "t1." 前缀且请求表是 t1 → 剥前缀；前缀是别的表 → 跳过
        let value = json!({"t1.age": {"$gt": 18}, "t2.dept": {"$eq": "eng"}, "name": {"$eq": "x"}});
        let conds = DsqpExecutor::parse_compound_conditions(&value, "t1");
        let fields: Vec<&str> = conds.iter().map(|(f, _)| f.as_str()).collect();
        assert!(fields.contains(&"age"), "t1.age 剥前缀为 age");
        assert!(fields.contains(&"name"), "无前缀键保留");
        assert!(!fields.contains(&"dept"), "t2 前缀键跳过");
    }
}

#[cfg(test)]
mod like_pattern_probe_tests {
    use super::*;

    /// 探针转正：like_pattern_to_regex 模式契约（% → .*，_ → .，其余转义）
    #[test]
    fn probe_pattern_output() {
        assert_eq!(DsqpExecutor::like_pattern_to_regex("hello%"), "hello.*");
        assert_eq!(DsqpExecutor::like_pattern_to_regex("hello_orld"), "hello.orld");
        assert_eq!(DsqpExecutor::like_pattern_to_regex("a.b"), "a\\.b", "点必须转义");
    }
}
