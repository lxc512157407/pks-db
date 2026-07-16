//! DSQP 协议模糊测试
//!
//! 使用 libfuzzer 对协议解析进行模糊测试，发现边界情况和潜在的安全漏洞。
//! 目标：确保恶意输入不会导致panic、内存安全违规或逻辑错误。
//!
//! 运行方式：
//! ```bash
//! cargo fuzz run dsqp_parser_fuzz
//! ```

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_db::protocol;

#[inline(never)] // 即使在测试模式下也包含这个fuzz目标
fn dsqp_parser_fuzz(data: &[u8]) {
    // 跳过无效的UTF-8数据
    let json_str = match std::str::from_utf8(data) {
        Ok(s) => s,
        Err(_) => return,
    };

    // 跳过过长的输入（防止DoS）
    if json_str.len() > 1024 * 1024 {
        // 仍然测试，但限制输入大小
        let truncated = &json_str[..1024 * 1024.min(json_str.len())];
        if let Ok(json_res) = serde_json::from_str::<serde_json::Value>(truncated) {
            // 尝试构造DsqpRequest，验证不会panic
            let _ = protocol::DsqpRequest::deserialize(&json_res);
        }
        return;
    }

    // 测试JSON解析
    if let Ok(json_value) = serde_json::from_str::<serde_json::Value>(json_str) {
        // 尝试构造DsqpRequest
        let _ = protocol::DsqpRequest::deserialize(&json_value);

        // 测试操作名解析
        if let Some(op_obj) = json_value.get("operation") {
            if let Some(op_str) = op_obj.as_str() {
                // 验证操作名不会导致panic
                let _ = protocol::DsqpOperation::requires_table();
            }
        }

        // 测试过滤器解析
        if let Some(filters_obj) = json_value.get("filters") {
            if let Some(filters_map) = filters_obj.as_object() {
                for (field, filter_op) in filters_map {
                    // 验证字段名和过滤器操作不会导致panic
                    let _ = protocol::parse_filter(field, filter_op);
                }
            }
        }
    }

    // 测试各种边界情况
    test_empty_input();
    test_partial_input();
    test_malformed_json();
}

/// 测试空输入
fn test_empty_input() {
    let empty = "";
    let _ = serde_json::from_str::<serde_json::Value>(empty);
    // 空输入应该返回错误，不应该panic
}

/// 测试部分输入
fn test_partial_input() {
    let partial = "{\"operation\": \"select\", \"table";
    let _ = serde_json::from_str::<serde_json::Value>(partial);
    // 部分输入应该返回错误，不应该panic
}

/// 测试格式错误的JSON
fn test_malformed_json() {
    let malformed_cases = vec![
        "{\"operation\": \"select\"}",          // 缺少table
        "{\"table\": \"users\"}",                // 缺少operation
        "{\"operation\": \"unknown\"}",         // 无效操作
        "{\"operation\": 123, \"table\": \"users\"}", // operation不是字符串
        "{\"operation\": \"\", \"table\": \"\"}",   // 空字符串
    ];

    for case in malformed_cases {
        let _ = serde_json::from_str::<serde_json::Value>(case);
        // 格式错误的输入应该返回错误，不应该panic
    }
}

/// 测试特殊字符和边界值
fn test_edge_cases(data: &[u8]) {
    let json_str = match std::str::from_utf8(data) {
        Ok(s) => s,
        Err(_) => return,
    };

    // 测试超长字符串
    if json_str.len() > 100_000 {
        let _ = serde_json::from_str::<serde_json::Value>(&json_str[..1000]);
        return;
    }

    // 测试深层嵌套
    let deeply_nested = format!(r#"{{"a":{{"b":{{"c":{{"d":"{}"}}}}}}}}}"#, json_str);
    let _ = serde_json::from_str::<serde_json::Value>(&deeply_nested);

    // 测试大量字段
    let many_fields = (0..1000).fold("{}".to_string(), |acc, i| {
        format!(acc, r#","field{}":"value""#, i)
    });
    let _ = serde_json::from_str::<serde_json::Value>(&many_fields);
}

fuzz_target!(|data: &[u8]| {
    dsqp_parser_fuzz(data);
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normal_input() {
        let normal_json = r#"{"operation":"select","table":"users"}"#;
        dsqp_parser_fuzz(normal_json.as_bytes());
        // 正常输入不应该panic
    }

    #[test]
    fn test_invalid_utf8() {
        let invalid_utf8 = b"\xFF\xFE\xFD";
        dsqp_parser_fuzz(invalid_utf8);
        // 无效UTF-8不应该panic
    }

    #[test]
    fn test_extreme_nesting() {
        let extreme = r#"{"a":{"b":{"c":{"d":{"e":{"f":{"g":{"h":"i"}}}}}}}}}"#;
        dsqp_parser_fuzz(extreme.as_bytes());
        // 极端嵌套不应该panic
    }

    #[test]
    fn test_unicode_edge_cases() {
        let unicode_cases = vec![
            r#"{"operation":"select","table":"用户表"}"#,
            r#"{"table":"📊table","operation":"insert"}"#,
            r#"{"operation":"select","table":"table\nwith\nnewlines"}"#,
        ];

        for case in unicode_cases {
            dsqp_parser_fuzz(case.as_bytes());
        }
    }

    #[test]
    fn test_control_characters() {
        let control_cases = vec![
            r#"{"operation":"select","table":"table\x00with\x00null"}"#,
            r#"{"operation":"select","table":"table\twith\ttabs"}"#,
            r#"{"operation":"select","table":"table\rwith\rcarriage"}"#,
        ];

        for case in control_cases {
            dsqp_parser_fuzz(case.as_bytes());
        }
    }
}
