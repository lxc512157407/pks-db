//! error.rs 覆盖率补充测试（铁律 16/17）。
//!
//! 覆盖现有 error_tests.rs 未触达的错误变体和分支：
//! - ConfigError/PluginError/CryptoError/Internal/NotImplemented 变体
//! - 带source链的错误变体（ConfigParse/ConfigSerialize/Postcard/Json/Io）
//! - source() 方法行为验证
//! - TypeMismatch 结构化字段

use pks_db::error::{PksError, PksResult};
use std::error::Error as StdError;

// ------------------------------------------------------------------------
// 1. 未覆盖的简单错误变体（Display 验证）
// ------------------------------------------------------------------------

/// ConfigError 应显示用户友好的配置错误消息。
#[test]
fn display_config_error() {
    let err = PksError::ConfigError("region_size_mb 不能为 0".to_string());
    assert_eq!(err.to_string(), "config error: region_size_mb 不能为 0");
}

/// PluginError 应显示插件错误消息。
#[test]
fn display_plugin_error() {
    let err = PksError::PluginError("插件加载失败: bitcask".to_string());
    assert_eq!(err.to_string(), "plugin error: 插件加载失败: bitcask");
}

/// CryptoError 应显示密码学错误消息。
#[test]
fn display_crypto_error() {
    let err = PksError::CryptoError("SM3 签名验证失败".to_string());
    assert_eq!(err.to_string(), "cryptographic error: SM3 签名验证失败");
}

/// Internal 应显示内部错误消息。
#[test]
fn display_internal() {
    let err = PksError::Internal("意外的数据结构状态".to_string());
    assert_eq!(err.to_string(), "internal error: 意外的数据结构状态");
}

/// NotImplemented 应显示功能未实现消息。
#[test]
fn display_not_implemented() {
    let err = PksError::NotImplemented("批量插入".to_string());
    assert_eq!(err.to_string(), "not implemented: 批量插入");
}

// ------------------------------------------------------------------------
// 2. TypeMismatch 结构化字段测试
// ------------------------------------------------------------------------

/// TypeMismatch 应正确格式化字段、期望类型和实际类型。
#[test]
fn display_type_mismatch() {
    let err = PksError::TypeMismatch {
        field: "age".to_string(),
        expected: "integer".to_string(),
        actual: "string".to_string(),
    };
    assert_eq!(
        err.to_string(),
        "type mismatch: field age expected integer, got string"
    );
}

/// TypeMismatch Debug 输出应包含所有结构化字段。
#[test]
fn debug_type_mismatch() {
    let err = PksError::TypeMismatch {
        field: "price".to_string(),
        expected: "float".to_string(),
        actual: "boolean".to_string(),
    };
    let debug_str = format!("{:?}", err);
    assert!(debug_str.contains("price"), "Debug 输出应包含字段名");
    assert!(debug_str.contains("float"), "Debug 输出应包含期望类型");
    assert!(debug_str.contains("boolean"), "Debug 输出应包含实际类型");
}

// ------------------------------------------------------------------------
// 3. source() 方法验证（铁律 19：错误链 Display/Debug 分离）
// ------------------------------------------------------------------------

/// ConfigParse 应保留底层 toml::de::Error 的 source 链。
#[test]
fn config_parse_has_source() {
    // 构造一个 toml 解析错误
    let toml_err = "invalid toml".parse::<toml::Value>().unwrap_err();
    let err = PksError::ConfigParse(toml_err);

    // source() 应返回 Some(toml::de::Error)
    assert!(err.source().is_some(), "ConfigParse 应有 source 错误");

    // Display 应显示用户友好消息（不含内部路径）
    let display = err.to_string();
    assert_eq!(display, "config parse error", "Display 应为用户友好消息");
}

/// ConfigSerialize 应保留底层 toml::ser::Error 的 source 链。
#[test]
fn config_serialize_has_source() {
    // 构造一个 toml 序列化错误（通过尝试序列化不兼容的数据）
    // 使用空 table 来触发序列化约束
    let toml_err = toml::to_string(&()).unwrap_err();
    let err = PksError::ConfigSerialize(toml_err);

    // source() 应返回 Some(toml::ser::Error)
    assert!(err.source().is_some(), "ConfigSerialize 应有 source 错误");

    // Display 应显示用户友好消息
    let display = err.to_string();
    assert_eq!(display, "config serialization error", "Display 应为用户友好消息");
}

/// Postcard 错误应保留底层 postcard::Error 的 source 链。
#[test]
fn postcard_error_has_source() {
    // 构造一个 postcard 反序列化错误（尝试从空字节切片反序列化）
    let postcard_err = postcard::from_bytes::<i32>(&[]).unwrap_err();
    let err = PksError::Postcard(postcard_err);

    // source() 应返回 Some(postcard::Error)
    assert!(err.source().is_some(), "Postcard 应有 source 错误");

    // Display 应显示用户友好消息
    let display = err.to_string();
    assert_eq!(display, "operation-layer serialization error", "Display 应为用户友好消息");
}

/// Json 错误应保留底层 serde_json::Error 的 source 链。
#[test]
fn json_error_has_source() {
    // 构造一个 JSON 解析错误
    let json_err = serde_json::from_str::<serde_json::Value>("invalid json").unwrap_err();
    let err = PksError::Json(json_err);

    // source() 应返回 Some(serde_json::Error)
    assert!(err.source().is_some(), "Json 应有 source 错误");

    // Display 应显示用户友好消息
    let display = err.to_string();
    assert_eq!(display, "JSON serialization error", "Display 应为用户友好消息");
}

/// Io 错误应保留底层 std::io::Error 的 source 链。
#[test]
fn io_error_has_source() {
    // 构造一个 IO 错误
    let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "文件未找到");
    let err = PksError::Io(io_err);

    // source() 应返回 Some(std::io::Error)
    assert!(err.source().is_some(), "Io 应有 source 错误");

    // Display 应显示用户友好消息
    let display = err.to_string();
    assert_eq!(display, "IO error", "Display 应为用户友好消息");
}

// ------------------------------------------------------------------------
// 4. PksResult<T> 类型别名使用验证
// ------------------------------------------------------------------------

/// PksResult<T> 应正确包装 Ok 值。
#[test]
fn pks_result_ok() {
    let result: PksResult<i32> = Ok(42);
    assert_eq!(result.ok(), Some(42));
}

/// PksResult<T> 应正确包装 Err 错误。
#[test]
fn pks_result_err() {
    let result: PksResult<i32> = Err(PksError::InvalidOperation("test".to_string()));
    assert!(result.is_err());
    match result {
        Err(PksError::InvalidOperation(msg)) => assert_eq!(msg, "test"),
        _ => panic!("期望 InvalidOperation 错误"),
    }
}

/// PksResult<T> 应支持 ? 操作符传播错误。
#[test]
fn pks_result_question_mark() {
    fn inner() -> PksResult<String> {
        Err(PksError::TableNotFound("users".to_string()))
    }

    fn outer() -> PksResult<i32> {
        let _s = inner()?; // 使用 ? 传播错误
        Ok(42)
    }

    let result = outer();
    assert!(result.is_err());
    match result {
        Err(PksError::TableNotFound(table)) => assert_eq!(table, "users"),
        _ => panic!("期望 TableNotFound 错误"),
    }
}

// ------------------------------------------------------------------------
// 5. Debug 输出验证（铁律 19：Debug 应包含完整结构）
// ------------------------------------------------------------------------

/// 错误的 Debug 输出应包含错误类型信息。
#[test]
fn debug_shows_error_type() {
    let err = PksError::StorageError("磁盘已满".to_string());
    let debug_str = format!("{:?}", err);
    assert!(
        debug_str.contains("StorageError"),
        "Debug 输出应包含错误类型"
    );
}

/// 带结构化字段的错误 Debug 输出应包含字段值。
#[test]
fn debug_shows_structured_fields() {
    let err = PksError::CapacityExceeded("内存超限: 512MB > 256MB".to_string());
    let debug_str = format!("{:?}", err);
    assert!(
        debug_str.contains("CapacityExceeded"),
        "Debug 输出应包含错误类型"
    );
    assert!(debug_str.contains("内存超限"), "Debug 输出应包含错误消息");
}

/// 带source的错误 Debug 输出应包含底层错误信息。
#[test]
fn debug_shows_source_chain() {
    let io_err = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "访问被拒绝");
    let err = PksError::Io(io_err);
    let debug_str = format!("{:?}", err);
    assert!(debug_str.contains("Io"), "Debug 输出应包含错误类型");
}

// ------------------------------------------------------------------------
// 6. 错误链完整性验证
// ------------------------------------------------------------------------

/// 错误链应允许追溯到根因。
#[test]
fn error_chain_traceability() {
    // 构造一个多层错误链
    let json_err = serde_json::from_str::<serde_json::Value>("{invalid}").unwrap_err();
    let err = PksError::Json(json_err);

    // 通过 source() 链可以追溯到原始错误
    let mut source = err.source();
    assert!(source.is_some(), "第一层 source 应存在");

    let mut depth = 0;
    while let Some(err) = source {
        depth += 1;
        source = err.source();
        // 限制遍历深度，防止无限循环
        if depth > 10 {
            break;
        }
    }

    assert!(depth >= 1, "错误链应至少有一层 source");
}
