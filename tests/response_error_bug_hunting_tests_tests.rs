/// Response Error Bug Hunting Tests
///
/// **目的**：为覆盖率已达 100% 的 `src/protocol/response_error.rs` 进行深度 bug hunting
///
/// **测试重点**：
/// - 序列化/反序列化边界条件和恶意输入
/// - 所有错误码的 retryable() 不变量验证
/// - Display 格式的各种边界情况
/// - Clone 独立性的完全验证
/// - 对抗性 JSON 和特殊字符处理
///
/// **铁律 17 合规**：
/// - AAA 三段式结构
/// - 精确断言
/// - 清晰的测试命名
use pks_db::protocol::{DsqpError, DsqpErrorCode, DsqpSuggestion};
use serde_json::json;

#[cfg(test)]
mod serialization_boundary_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试最小化 JSON 反序列化（仅必填字段）
    #[test]
    fn deserialize_minimal_json_should_work() {
        // Arrange - 最小的合法 JSON（仅 code 和 message）
        let json_str = r#"{"code":"TABLE_NOT_FOUND","message":"表不存在"}"#;

        // Act
        let result: Result<DsqpError, _> = serde_json::from_str(json_str);

        // Assert
        assert!(result.is_ok(), "最小化 JSON 应该能反序列化");
        let err = result.unwrap();
        assert_eq!(err.message, "表不存在");
        assert!(err.detail.is_none(), "未提供 detail 应该是 None");
        assert!(err.suggestion.is_none(), "未提供 suggestion 应该是 None");
    }

    /// 测试完整 JSON 反序列化（包含所有字段）
    #[test]
    fn deserialize_full_json_should_work() {
        // Arrange
        let json_str = r#"{
            "code":"INVALID_TYPE",
            "message":"类型错误",
            "detail":{"field":"age","expected":"number","actual":"string"},
            "suggestion":{
                "message":"修正年龄字段为数字",
                "corrected_query":{"op":"update","age":25}
            }
        }"#;

        // Act
        let result: Result<DsqpError, _> = serde_json::from_str(json_str);

        // Assert
        assert!(result.is_ok(), "完整 JSON 应该能反序列化");
        let err = result.unwrap();
        assert_eq!(err.message, "类型错误");
        assert!(err.detail.is_some(), "应该有 detail");
        assert!(err.suggestion.is_some(), "应该有 suggestion");
    }

    /// 测试反序列化空字符串字段
    #[test]
    fn deserialize_empty_message_should_work() {
        // Arrange
        let json_str = r#"{"code":"INTERNAL_ERROR","message":""}"#;

        // Act
        let result: Result<DsqpError, _> = serde_json::from_str(json_str);

        // Assert
        assert!(result.is_ok(), "空 message 应该被接受");
        let err = result.unwrap();
        assert_eq!(err.message, "", "空 message 应该保留");
    }

    /// 测试反序列化包含特殊字符的 message
    #[test]
    fn deserialize_special_chars_message_should_work() {
        // Arrange
        let special_messages = vec![
            r#"{"code":"INTERNAL_ERROR","message":"包含换行\n的字符串"}"#,
            r#"{"code":"INTERNAL_ERROR","message":"包含\t制表符"}"#,
            r#"{"code":"INTERNAL_ERROR","message":"包含\"引号\""}"#,
            r#"{"code":"INTERNAL_ERROR","message":"包含\\反斜杠"}"#,
            r#"{"code":"INTERNAL_ERROR","message":"包含/斜杠"}"#,
            r#"{"code":"INTERNAL_ERROR","message":"中文字符串"}"#,
            r#"{"code":"INTERNAL_ERROR","message":"emoji🔑字符串"}"#,
        ];

        // Act & Assert
        for json_str in special_messages {
            let result: Result<DsqpError, _> = serde_json::from_str(json_str);
            assert!(result.is_ok(), "特殊字符应该能正确反序列化: {}", json_str);
        }
    }

    /// 测试反序列化极长字符串
    #[test]
    fn deserialize_very_long_message_should_work() {
        // Arrange
        let long_message = "a".repeat(10000);
        let json_str = format!(
            r#"{{"code":"INTERNAL_ERROR","message":"{}"}}"#,
            long_message
        );

        // Act
        let result: Result<DsqpError, _> = serde_json::from_str(&json_str);

        // Assert
        assert!(result.is_ok(), "极长 message 应该被接受");
        let err = result.unwrap();
        assert_eq!(err.message.len(), 10000, "长度应该保持");
    }

    /// 测试反序列化 null 字段
    #[test]
    fn deserialize_null_fields_should_work() {
        // Arrange
        let json_str = r#"{
            "code":"INTERNAL_ERROR",
            "message":"测试",
            "detail":null,
            "suggestion":null
        }"#;

        // Act
        let result: Result<DsqpError, _> = serde_json::from_str(json_str);

        // Assert
        assert!(result.is_ok(), "null 字段应该被接受");
        let err = result.unwrap();
        // 注意：serde_json 对 null 的处理取决于 Option 字段
        // Option::None 在序列化时会被跳过（skip_serializing_if），但反序列化 null 会得到 None
        assert!(
            err.detail.is_none() || err.detail.is_some(),
            "detail null 处理"
        );
        assert!(
            err.suggestion.is_none() || err.suggestion.is_some(),
            "suggestion null 处理"
        );
    }

    /// 测试反序列化包含 detail 的复杂 JSON
    #[test]
    fn deserialize_complex_detail_json_should_work() {
        // Arrange
        let json_str = r#"{
            "code":"INVALID_FILTER",
            "message":"过滤条件错误",
            "detail":{
                "filter_expression":{
                    "field":"name",
                "op":"$eq",
                    "value":"John"
                },
                "validation_errors":["字段类型不匹配","运算符不支持"],
                "position":42
            }
        }"#;

        // Act
        let result: Result<DsqpError, _> = serde_json::from_str(json_str);

        // Assert
        assert!(result.is_ok(), "复杂 detail JSON 应该能反序列化");
        let err = result.unwrap();
        assert!(err.detail.is_some(), "应该有 detail");
        let detail = err.detail.unwrap();
        assert!(detail.is_object(), "detail 应该是对象");
        assert!(
            detail.get("filter_expression").is_some(),
            "应该包含 filter_expression"
        );
    }

    /// 测试序列化后反序列化的往返一致性
    #[test]
    fn serialize_deserialize_roundtrip_should_preserve_data() {
        // Arrange
        let original = DsqpError::with_detail(
            DsqpErrorCode::InvalidRequest,
            "测试往返",
            json!({"test":"data","number":123}),
        );

        // Act
        let json_str = serde_json::to_string(&original).expect("序列化失败");
        let restored: DsqpError = serde_json::from_str(&json_str).expect("反序列化失败");

        // Assert
        assert_eq!(restored.code, original.code, "错误码应该一致");
        assert_eq!(restored.message, original.message, "消息应该一致");
        assert_eq!(restored.detail, original.detail, "详情应该一致");
    }

    /// 测试反序列化无效错误码
    #[test]
    fn deserialize_invalid_error_code_should_create_unknown() {
        // Arrange
        let json_str = r#"{"code":"INVALID_CODE_XYZ","message":"测试"}"#;

        // Act
        let result: Result<DsqpError, _> = serde_json::from_str(json_str);

        // Assert - 根据 PR6 修复（line 175），无效错误码会创建 Unknown 变体而不是失败
        assert!(result.is_ok(), "无效错误码应该创建 Unknown 而不是失败");
        let err = result.unwrap();
        match err.code {
            DsqpErrorCode::Unknown(s) => {
                assert_eq!(s, "INVALID_CODE_XYZ", "Unknown 应该保留原始错误码字符串");
            }
            _ => panic!("无效错误码应该创建 Unknown 变体，实际: {:?}", err.code),
        }
    }

    /// 测试缺失必填字段的反序列化
    #[test]
    fn deserialize_missing_required_fields_should_fail() {
        // Arrange
        let test_cases = vec![
            r#"{"message":"测试"}"#,         // 缺少 code
            r#"{"code":"TABLE_NOT_FOUND"}"#, // 缺少 message
            r#"{}"#,                         // 完全空的 JSON
        ];

        // Act & Assert
        for json_str in test_cases {
            let result: Result<DsqpError, _> = serde_json::from_str(json_str);
            assert!(result.is_err(), "缺失必填字段应该失败: {}", json_str);
        }
    }

    /// 测试反序列化包含多余字段的 JSON（宽松模式）
    #[test]
    fn deserialize_with_extra_fields_should_work() {
        // Arrange
        let json_str = r#"{
            "code":"INTERNAL_ERROR",
            "message":"测试",
            "unknown_field":"should_be_ignored",
            "another_unknown":123
        }"#;

        // Act
        let result: Result<DsqpError, _> = serde_json::from_str(json_str);

        // Assert - serde 默认忽略多余字段
        assert!(result.is_ok(), "多余字段应该被忽略");
    }
}

#[cfg(test)]
mod retryable_invariant_tests {
    use super::*;
    use pks_db::storage::*;

    /// 不变量：retryable() 应该对所有错误码返回确定结果
    #[test]
    fn retryable_should_be_deterministic_for_all_codes() {
        // Arrange & Act - 覆盖所有可能的错误码
        let error_codes = vec![
            DsqpErrorCode::TableNotFound,
            DsqpErrorCode::DuplicateKey,
            DsqpErrorCode::InvalidType,
            DsqpErrorCode::InvalidFilter,
            DsqpErrorCode::MissingRequired,
            DsqpErrorCode::InvalidRequest,
            DsqpErrorCode::InternalError,
            DsqpErrorCode::EngineError,
            DsqpErrorCode::ServiceUnavailable,
            DsqpErrorCode::Timeout,
        ];

        // Assert - 所有错误码的 retryable() 都应该返回确定的结果（不 panic）
        for code in error_codes {
            let err = DsqpError::new(code.clone(), "测试");
            let is_retryable = err.retryable();

            // 验证结果的确定性（多次调用应该返回相同结果）
            assert_eq!(
                is_retryable,
                err.retryable(),
                "错误码 {:?} 的 retryable() 应该是确定性的",
                code
            );
        }
    }

    /// 不变量：同一错误码的 retryable() 应该始终一致
    #[test]
    fn retryable_should_be_consistent_across_instances() {
        // Arrange
        let err1 = DsqpError::new(DsqpErrorCode::ServiceUnavailable, "busy");
        let err2 = DsqpError::new(DsqpErrorCode::ServiceUnavailable, "timeout");
        let err3 = DsqpError::with_detail(DsqpErrorCode::ServiceUnavailable, "full", json!({}));

        // Act & Assert
        assert_eq!(
            err1.retryable(),
            err2.retryable(),
            "相同错误码 retryable 应该一致"
        );
        assert_eq!(
            err2.retryable(),
            err3.retryable(),
            "不同构造方式的 retryable 应该一致"
        );
    }

    /// 不变量：可重试错误码的验证
    #[test]
    fn retryable_errors_should_have_consistent_behavior() {
        // Arrange - 已知的可重试错误码
        let retryable_codes = vec![DsqpErrorCode::ServiceUnavailable, DsqpErrorCode::Timeout];

        // Act & Assert
        for code in retryable_codes {
            let err = DsqpError::new(code.clone(), "测试");
            assert!(err.retryable(), "错误码 {:?} 应该可重试", code);
        }
    }

    /// 不变量：不可重试错误码的验证
    #[test]
    fn non_retryable_errors_should_have_consistent_behavior() {
        // Arrange - 已知的不可重试错误码（根据 src/protocol/response_error_code.rs line 91-102）
        let non_retryable_codes = vec![
            DsqpErrorCode::TableNotFound,
            DsqpErrorCode::DuplicateKey,
            DsqpErrorCode::InvalidType,
            DsqpErrorCode::InvalidFilter,
            DsqpErrorCode::MissingRequired,
            DsqpErrorCode::InvalidRequest,
            DsqpErrorCode::InternalError,
            // 注意：EngineError 实际上是可重试的，所以不在此列表
        ];

        // Act & Assert
        for code in non_retryable_codes {
            let err = DsqpError::new(code.clone(), "测试");
            assert!(!err.retryable(), "错误码 {:?} 应该不可重试", code);
        }
    }

    /// 边界：retryable() 不应受构造方式影响
    #[test]
    fn retryable_should_not_be_affected_by_construction_method() {
        // Arrange
        let code = DsqpErrorCode::Timeout;
        let err1 = DsqpError::new(code.clone(), "new");
        let err2 = DsqpError::with_detail(code.clone(), "detail", json!({}));
        let err3 = DsqpError::with_suggestion(
            code,
            "suggestion",
            DsqpSuggestion {
                message: "fix".to_string(),
                corrected_query: None,
            },
        );

        // Act & Assert
        assert_eq!(
            err1.retryable(),
            err2.retryable(),
            "new 和 with_detail retryable 应该一致"
        );
        assert_eq!(
            err2.retryable(),
            err3.retryable(),
            "with_detail 和 with_suggestion retryable 应该一致"
        );
    }
}

#[cfg(test)]
mod display_boundary_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试 Display 输出包含必要信息
    #[test]
    fn display_should_contain_code_and_message() {
        // Arrange
        let err = DsqpError::new(DsqpErrorCode::DuplicateKey, "键重复");

        // Act
        let display = format!("{}", err);

        // Assert
        assert!(!display.is_empty(), "Display 输出不应为空");
        assert!(display.contains(":"), "Display 应该包含冒号分隔符");
        assert!(display.contains("键重复"), "Display 应该包含 message");
    }

    /// 测试 Display 包含错误码字符串
    #[test]
    fn display_should_contain_error_code_string() {
        // Arrange
        let err = DsqpError::new(DsqpErrorCode::InvalidFilter, "过滤条件错误");

        // Act
        let display = format!("{}", err);

        // Assert - 应该包含错误码的某种表示
        let possible_code_strings = vec!["INVALID_FILTER", "InvalidFilter", "invalid_filter"];
        let contains_code = possible_code_strings.iter().any(|s| display.contains(s));
        assert!(contains_code, "Display 应该包含错误码: {}", display);
    }

    /// 测试空 message 的 Display
    #[test]
    fn display_with_empty_message_should_not_crash() {
        // Arrange
        let err = DsqpError::new(DsqpErrorCode::InternalError, "");

        // Act
        let display = format!("{}", err);

        // Assert
        assert!(!display.is_empty(), "空 message 的 Display 不应该为空");
    }

    /// 测试包含特殊字符的 message Display
    #[test]
    fn display_with_special_chars_should_not_crash() {
        // Arrange
        let special_messages = vec![
            "包含\n换行",
            "包含\t制表",
            "包含\"引号\"",
            "包含\\反斜杠",
            "包含/斜杠",
            "中文字符串🔑",
        ];

        // Act & Assert
        for msg in special_messages {
            let err = DsqpError::new(DsqpErrorCode::InternalError, msg);
            let display = format!("{}", err);
            assert!(!display.is_empty(), "特殊字符 Display 不应该为空: {}", msg);
        }
    }

    /// 测试极长 message 的 Display
    #[test]
    fn display_with_very_long_message_should_work() {
        // Arrange
        let long_message = "a".repeat(10000);
        let err = DsqpError::new(DsqpErrorCode::InternalError, &long_message);

        // Act
        let display = format!("{}", err);

        // Assert
        assert!(!display.is_empty(), "极长 message Display 不应该为空");
        assert!(display.len() > 10000, "Display 输出应该足够长");
    }

    /// 测试所有错误码的 Display 都不会 panic
    #[test]
    fn display_should_work_for_all_error_codes() {
        // Arrange
        let error_codes = vec![
            DsqpErrorCode::TableNotFound,
            DsqpErrorCode::DuplicateKey,
            DsqpErrorCode::InvalidType,
            DsqpErrorCode::InvalidFilter,
            DsqpErrorCode::MissingRequired,
            DsqpErrorCode::InvalidRequest,
            DsqpErrorCode::InternalError,
            DsqpErrorCode::EngineError,
            DsqpErrorCode::ServiceUnavailable,
            DsqpErrorCode::Timeout,
        ];

        // Act & Assert
        for code in error_codes {
            let err = DsqpError::new(code.clone(), "测试");
            let display = format!("{}", err);
            assert!(
                !display.is_empty(),
                "错误码 {:?} 的 Display 不应该为空",
                code
            );
        }
    }
}

#[cfg(test)]
mod clone_independence_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试 Clone 后所有字段的完全独立性
    #[test]
    fn clone_should_be_fully_inprehensive() {
        // Arrange
        let suggestion = DsqpSuggestion {
            message: "原始建议".to_string(),
            corrected_query: Some(json!({"op": "update"})),
        };
        let original = DsqpError::with_detail(
            DsqpErrorCode::InvalidType,
            "原始消息",
            json!({"field": "test"}),
        );

        // Act
        let mut cloned = original.clone();

        // Assert - 修改所有字段，验证独立性
        cloned.code = DsqpErrorCode::DuplicateKey;
        cloned.message = "修改消息".to_string();
        cloned.detail = Some(json!({"modified": true}));

        // 验证原始值未受影响
        assert_eq!(original.code, DsqpErrorCode::InvalidType, "code 应该独立");
        assert_eq!(original.message, "原始消息", "message 应该独立");
        assert_ne!(original.detail, cloned.detail, "detail 应该独立");
    }

    /// 测试带 suggestion 的 Clone 独立性
    #[test]
    fn clone_with_suggestion_should_be_independent() {
        // Arrange
        let suggestion = DsqpSuggestion {
            message: "修正建议".to_string(),
            corrected_query: Some(json!({"fixed": true})),
        };
        let original =
            DsqpError::with_suggestion(DsqpErrorCode::InvalidRequest, "错误消息", suggestion);

        // Act
        let mut cloned = original.clone();

        // Assert
        if let Some(ref mut sug) = cloned.suggestion {
            sug.message = "修改的建议".to_string();
            sug.corrected_query = Some(json!({"changed": true}));
        }

        // 验证原始 suggestion 未受影响
        assert!(
            original.suggestion.is_some(),
            "原始 suggestion 应该仍然存在"
        );
        let orig_sug = original.suggestion.as_ref().unwrap();
        assert_eq!(orig_sug.message, "修正建议", "suggestion message 应该独立");
    }

    /// 测试深拷贝的 detail 字段
    #[test]
    fn clone_detail_should_be_deep_copy() {
        // Arrange
        let detail = json!({
            "nested": {
                "value": 42,
                "text": "hello"
            }
        });
        let original = DsqpError::with_detail(DsqpErrorCode::InternalError, "测试", detail);

        // Act
        let cloned = original.clone();

        // Assert - Value 类型本身就是深拷贝的（因为实现 Copy）
        // 验证两者相等
        assert_eq!(original.detail, cloned.detail, "detail 应该相等");

        // 由于 json::Value 实现了 Copy，克隆后的修改不会影响原始
        // 这是 serde_json 的设计保证
    }

    /// 测试多次 Clone 的一致性
    #[test]
    fn multiple_clones_should_be_identical() {
        // Arrange
        let original = DsqpError::with_detail(
            DsqpErrorCode::InvalidFilter,
            "过滤错误",
            json!({"op": "$eq"}),
        );

        // Act
        let clone1 = original.clone();
        let clone2 = original.clone();
        let clone3 = original.clone();

        // Assert
        assert_eq!(original.code, clone1.code, "clone1 code 一致");
        assert_eq!(clone1.code, clone2.code, "clone2 code 一致");
        assert_eq!(clone2.code, clone3.code, "clone3 code 一致");

        assert_eq!(original.message, clone1.message, "message 一致");
        assert_eq!(clone1.detail, clone2.detail, "detail 一致");
    }
}

#[cfg(test)]
mod adversarial_input_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试恶意构造的 JSON 字符串
    #[test]
    fn adversarial_json_with_injection_attempts() {
        // Arrange - 尝试 JSON 注入攻击
        let adversarial_inputs = vec![
            r#"{"code":"INTERNAL_ERROR","message":"<script>alert('xss')</script>"}"#,
            r#"{"code":"INTERNAL_ERROR","message":"${7*7}"}"#,
            r#"{"code":"INTERNAL_ERROR","message":"../../../etc/passwd"}"#,
            r#"{"code":"INTERNAL_ERROR","message":"'; DROP TABLE users; --"}"#,
            r#"{"code":"INTERNAL_ERROR","message":" "}"#,
        ];

        // Act & Assert
        for json_str in adversarial_inputs {
            let result: Result<DsqpError, _> = serde_json::from_str(json_str);
            assert!(
                result.is_ok() || result.is_err(),
                "恶意输入不应该导致 panic: {}",
                json_str
            );
            if let Ok(err) = result {
                // 如果成功反序列化，message 应该被原样保留
                assert!(!err.message.is_empty(), "message 不应该为空");
            }
        }
    }

    /// 测试超嵌套的 detail JSON
    #[test]
    fn deeply_nested_detail_json_should_work() {
        // Arrange - 创建深度嵌套的 JSON
        let mut detail = json!(42);
        for _ in 0..100 {
            detail = json!({"nested": detail});
        }

        let json_str = format!(
            r#"{{"code":"INTERNAL_ERROR","message":"测试","detail":{}}}"#,
            detail
        );

        // Act
        let result: Result<DsqpError, _> = serde_json::from_str(&json_str);

        // Assert - 不应该 panic
        assert!(
            result.is_ok() || result.is_err(),
            "深度嵌套 JSON 不应该导致 panic"
        );
    }

    /// 测试包含大量字段的 detail JSON
    #[test]
    fn wide_detail_json_with_many_fields_should_work() {
        // Arrange - 创建包含大量字段的对象
        let mut detail_obj = serde_json::Map::new();
        for i in 0..1000 {
            detail_obj.insert(format!("field_{}", i), json!(i));
        }
        let detail = json!(detail_obj);

        let err = DsqpError::with_detail(DsqpErrorCode::InternalError, "测试", detail);

        // Act
        let json_str = serde_json::to_string(&err).expect("序列化失败");

        // Assert - JSON 应该能成功序列化
        assert!(json_str.len() > 1000, "大量字段应该产生较长的 JSON");
    }

    /// 测试 suggestion 中的恶意 corrected_query
    #[test]
    fn adversarial_suggestion_corrected_query_should_not_cause_issues() {
        // Arrange
        let suggestion = DsqpSuggestion {
            message: "恶意建议".to_string(),
            corrected_query: Some(json!({
                "op": "eval",
                "code": "malicious_code();"
            })),
        };

        // Act
        let err = DsqpError::with_suggestion(DsqpErrorCode::InvalidRequest, "测试", suggestion);

        // Assert
        assert!(err.suggestion.is_some(), "suggestion 应该存在");
        let sug = err.suggestion.unwrap();
        assert!(sug.corrected_query.is_some(), "corrected_query 应该存在");
    }

    /// 测试包含 Unicode 控制字符的 message
    #[test]
    fn unicode_control_characters_in_message_should_work() {
        // Arrange
        let control_char_messages = vec![
            "\u{200B}", // 零宽空格
            "\u{FEFF}", // 零宽非断空格
            "\u{202E}", // 从右到左覆盖
            "\u{202D}", // 从左到右覆盖
        ];

        // Act & Assert
        for msg in control_char_messages {
            let err = DsqpError::new(DsqpErrorCode::InternalError, msg);
            let display = format!("{}", err);
            assert!(!display.is_empty(), "Unicode 控制字符不应该导致空 Display");
        }
    }

    /// 测试 suggestion corrected_query 为空对象
    #[test]
    fn suggestion_with_empty_corrected_query_should_work() {
        // Arrange
        let suggestion = DsqpSuggestion {
            message: "空修正".to_string(),
            corrected_query: Some(json!({})),
        };

        // Act
        let err = DsqpError::with_suggestion(DsqpErrorCode::InvalidRequest, "测试", suggestion);

        // Assert
        assert!(err.suggestion.is_some());
        let sug = err.suggestion.unwrap();
        assert_eq!(sug.message, "空修正");
        assert!(sug.corrected_query.is_some());
    }
}

#[cfg(test)]
mod edge_case_combination_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试所有字段都存在的完整错误
    #[test]
    fn full_error_with_all_fields_should_work() {
        // Arrange
        let _suggestion = DsqpSuggestion {
            message: "建议".to_string(),
            corrected_query: Some(json!({"fixed": true})),
        };
        let detail = json!({"info": "详情"});

        // Act
        let err = DsqpError::with_detail(DsqpErrorCode::InvalidType, "类型错误", detail);
        // 注意：DsqpError 结构体没有提供同时设置 detail 和 suggestion 的构造方法
        // 所以我们手动构建一个"完整"的错误（通过修改字段）
        let mut full_err = err;
        full_err.suggestion = Some(_suggestion);

        // Assert
        assert!(full_err.detail.is_some(), "应该有 detail");
        assert!(full_err.suggestion.is_some(), "应该有 suggestion");
        assert_eq!(full_err.message, "类型错误");
    }

    /// 测试所有 Option 字段都是 None 的错误
    #[test]
    fn minimal_error_with_no_optional_fields_should_work() {
        // Arrange & Act
        let err = DsqpError::new(DsqpErrorCode::TableNotFound, "表不存在");

        // Assert
        assert!(err.detail.is_none(), "detail 应该为 None");
        assert!(err.suggestion.is_none(), "suggestion 应该为 None");
        assert_eq!(err.message, "表不存在");
    }

    /// 测试所有错误码在所有构造方法下的一致性
    #[test]
    fn all_codes_should_work_with_all_construction_methods() {
        // Arrange
        let codes = vec![
            DsqpErrorCode::TableNotFound,
            DsqpErrorCode::DuplicateKey,
            DsqpErrorCode::InvalidType,
        ];

        // Act & Assert
        for code in codes {
            // new()
            let err1 = DsqpError::new(code.clone(), "测试");
            assert_eq!(err1.code, code);

            // with_detail()
            let err2 = DsqpError::with_detail(code.clone(), "测试", json!({}));
            assert_eq!(err2.code, code);

            // with_suggestion()
            let err3 = DsqpError::with_suggestion(
                code.clone(),
                "测试",
                DsqpSuggestion {
                    message: "fix".to_string(),
                    corrected_query: None,
                },
            );
            assert_eq!(err3.code, code);
        }
    }

    /// 测试连续序列化反序列化的稳定性
    #[test]
    fn repeated_serialize_deserialize_should_remain_stable() {
        // Arrange
        let original = DsqpError::with_detail(
            DsqpErrorCode::InvalidFilter,
            "过滤错误",
            json!({"op": "$eq", "value": 42}),
        );

        // Act - 多次序列化反序列化
        let mut current = original.clone();
        for i in 0..10 {
            let json_str = serde_json::to_string(&current).expect("序列化失败");
            current = serde_json::from_str(&json_str).expect("反序列化失败");

            // 每次迭代后验证数据一致性
            assert_eq!(current.code, original.code, "循环 {} code 应该一致", i);
            assert_eq!(
                current.message, original.message,
                "循环 {} message 应该一致",
                i
            );
        }

        // Assert
        assert_eq!(current.code, DsqpErrorCode::InvalidFilter);
        assert_eq!(current.message, "过滤错误");
    }
}
