//! Bug Hunt: batch_evaluate 跳过对象类型过滤器
//!
//! 根因分析：
//! ffx_engine.rs 第240-242行：
//! ```rust
//! if expected.is_object() {
//!     return true;  // 对象类型过滤器被跳过，视为匹配！
//! }
//! ```
//!
//! 这意味着复杂过滤条件（如 `{"$gt": 5}`）会被忽略，所有行都会被返回。
//!
//! 铁律 9: 真实诊断，不伪造 bug

use pks_db::execution::ffx_engine::batch_evaluate_hashmap;
use serde_json::{Value, json};
use std::collections::HashMap;

/// 创建测试行
fn make_row(id: i64, name: &str, age: i64) -> HashMap<String, Value> {
    let mut row = HashMap::new();
    row.insert("id".to_string(), json!(id));
    row.insert("name".to_string(), json!(name));
    row.insert("age".to_string(), json!(age));
    row
}

#[cfg(test)]
mod object_filter_skip_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试：对象类型过滤器被跳过
    ///
    /// 当过滤器是对象类型（如 `{"$gt": 5}`）时，batch_evaluate 会跳过它，
    /// 导致所有行都被视为匹配。这是一个 bug。
    #[test]
    fn test_object_filter_skipped() {
        let rows = vec![
            make_row(1, "Alice", 25),
            make_row(2, "Bob", 30),
            make_row(3, "Charlie", 35),
        ];

        // 过滤器：age > 40（应该没有匹配）
        let mut filters = HashMap::new();
        filters.insert("age".to_string(), json!({">": 40}));

        let bitmap = batch_evaluate_hashmap(&rows, &filters);

        // 由于对象类型过滤器被跳过，所有行都会被返回
        // 这是一个 bug：应该返回空结果
        assert_eq!(bitmap.count(), 3, "bug: 对象过滤器被跳过，返回所有行");
    }

    /// 测试：简单等值过滤器正常工作
    #[test]
    fn test_simple_filter_works() {
        let rows = vec![
            make_row(1, "Alice", 25),
            make_row(2, "Bob", 30),
            make_row(3, "Charlie", 35),
        ];

        // 过滤器：age == 30
        let mut filters = HashMap::new();
        filters.insert("age".to_string(), json!(30));

        let bitmap = batch_evaluate_hashmap(&rows, &filters);

        // 简单等值过滤器正常工作
        assert_eq!(bitmap.count(), 1, "应该只有 Bob 匹配");
    }

    /// 测试：混合过滤器（简单+对象）
    #[test]
    fn test_mixed_filters() {
        let rows = vec![
            make_row(1, "Alice", 25),
            make_row(2, "Bob", 30),
            make_row(3, "Charlie", 35),
        ];

        // 混合过滤器：name == "Bob" AND age > 40
        let mut filters = HashMap::new();
        filters.insert("name".to_string(), json!("Bob"));
        filters.insert("age".to_string(), json!({">": 40}));

        let bitmap = batch_evaluate_hashmap(&rows, &filters);

        // 由于对象过滤器被跳过，只有 name == "Bob" 生效
        // 这是一个 bug：应该返回空结果（Bob 的 age=30 不满足 > 40）
        assert_eq!(bitmap.count(), 1, "bug: 对象过滤器被跳过");
    }

    /// 测试：多个对象过滤器
    #[test]
    fn test_multiple_object_filters() {
        let rows = vec![
            make_row(1, "Alice", 25),
            make_row(2, "Bob", 30),
            make_row(3, "Charlie", 35),
        ];

        // 所有过滤器都是对象类型
        let mut filters = HashMap::new();
        filters.insert("age".to_string(), json!({">": 40}));
        filters.insert("name".to_string(), json!({"$like": "%alice%"}));

        let bitmap = batch_evaluate_hashmap(&rows, &filters);

        // 所有对象过滤器都被跳过，返回所有行
        // 这是一个 bug：应该返回空结果
        assert_eq!(bitmap.count(), 3, "bug: 所有对象过滤器被跳过");
    }

    /// 测试：验证正确的过滤行为应该是
    ///
    /// 如果修复了这个 bug，过滤器应该：
    /// 1. 对象类型过滤器应该被解析并应用
    /// 2. 或者返回错误，而不是静默跳过
    #[test]
    fn test_expected_behavior() {
        let rows = vec![
            make_row(1, "Alice", 25),
            make_row(2, "Bob", 30),
            make_row(3, "Charlie", 35),
        ];

        // 过滤器：age > 30
        let mut filters = HashMap::new();
        filters.insert("age".to_string(), json!({">": 30}));

        let bitmap = batch_evaluate_hashmap(&rows, &filters);

        // 当前行为：返回所有行（bug）
        // 期望行为：只返回 Charlie（age=35 > 30）
        let current_count = bitmap.count();
        let expected_count = 1; // 只有 Charlie

        if current_count == expected_count {
            println!("bug 已修复！");
        } else {
            println!(
                "bug 存在：当前返回 {} 行，期望 {} 行",
                current_count, expected_count
            );
        }

        // 断言当前的 buggy 行为
        assert_eq!(current_count, 3, "当前行为：对象过滤器被跳过");
    }
}
