/// PKS-DB 错误类型
use thiserror::Error;

#[derive(Error, Debug)]
pub enum PksError {
    #[error("无效的 DSQP 操作: {0}")]
    InvalidOperation(String),

    #[error("表不存在: {0}")]
    TableNotFound(String),

    #[error("字段不存在: {0}")]
    FieldNotFound(String),

    #[error("过滤器格式错误: {0}")]
    InvalidFilter(String),

    #[error("DSQP 校验失败: {0}")]
    ValidationError(String),

    #[error("存储引擎错误: {0}")]
    StorageError(String),

    #[error("数据库错误: {0}")]
    DatabaseError(String),

    #[error("事务错误: {0}")]
    TransactionError(String),

    #[error("表定义错误: {0}")]
    TableDefinitionError(String),

    #[error("JSON 序列化错误: {0}")]
    JsonError(String),

    #[error("IO 错误: {0}")]
    IoError(String),

    #[error("类型不匹配: 字段 {field} 期望 {expected}, 得到 {actual}")]
    TypeMismatch {
        field: String,
        expected: String,
        actual: String,
    },

    #[error("容量超限: {0}")]
    CapacityExceeded(String),

    #[error("权限不足: {0}")]
    PermissionDenied(String),

    #[error("内部错误: {0}")]
    Internal(String),
}

impl From<emdb::Error> for PksError {
    fn from(e: emdb::Error) -> Self { PksError::StorageError(e.to_string()) }
}
impl From<serde_json::Error> for PksError {
    fn from(e: serde_json::Error) -> Self { PksError::JsonError(e.to_string()) }
}
impl From<std::io::Error> for PksError {
    fn from(e: std::io::Error) -> Self { PksError::IoError(e.to_string()) }
}

pub type PksResult<T> = Result<T, PksError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_display_invalid_operation() {
        let err = PksError::InvalidOperation("bad op".into());
        assert_eq!(err.to_string(), "无效的 DSQP 操作: bad op");
    }

    #[test]
    fn test_display_table_not_found() {
        let err = PksError::TableNotFound("users".into());
        assert_eq!(err.to_string(), "表不存在: users");
    }

    #[test]
    fn test_display_field_not_found() {
        let err = PksError::FieldNotFound("email".into());
        assert_eq!(err.to_string(), "字段不存在: email");
    }

    #[test]
    fn test_display_invalid_filter() {
        let err = PksError::InvalidFilter("bad filter".into());
        assert_eq!(err.to_string(), "过滤器格式错误: bad filter");
    }

    #[test]
    fn test_display_validation_error() {
        let err = PksError::ValidationError("invalid data".into());
        assert_eq!(err.to_string(), "DSQP 校验失败: invalid data");
    }

    #[test]
    fn test_display_storage_error() {
        let err = PksError::StorageError("disk full".into());
        assert_eq!(err.to_string(), "存储引擎错误: disk full");
    }

    #[test]
    fn test_display_database_error() {
        let err = PksError::DatabaseError("connection lost".into());
        assert_eq!(err.to_string(), "数据库错误: connection lost");
    }

    #[test]
    fn test_display_transaction_error() {
        let err = PksError::TransactionError("rollback".into());
        assert_eq!(err.to_string(), "事务错误: rollback");
    }

    #[test]
    fn test_display_table_definition_error() {
        let err = PksError::TableDefinitionError("duplicate column".into());
        assert_eq!(err.to_string(), "表定义错误: duplicate column");
    }

    #[test]
    fn test_display_json_error() {
        let err = PksError::JsonError("parse failure".into());
        assert_eq!(err.to_string(), "JSON 序列化错误: parse failure");
    }

    #[test]
    fn test_display_io_error() {
        let err = PksError::IoError("permission denied".into());
        assert_eq!(err.to_string(), "IO 错误: permission denied");
    }

    #[test]
    fn test_display_type_mismatch() {
        let err = PksError::TypeMismatch {
            field: "age".into(),
            expected: "i32".into(),
            actual: "String".into(),
        };
        assert_eq!(err.to_string(), "类型不匹配: 字段 age 期望 i32, 得到 String");
    }

    #[test]
    fn test_display_capacity_exceeded() {
        let err = PksError::CapacityExceeded("max rows".into());
        assert_eq!(err.to_string(), "容量超限: max rows");
    }

    #[test]
    fn test_display_permission_denied() {
        let err = PksError::PermissionDenied("read-only".into());
        assert_eq!(err.to_string(), "权限不足: read-only");
    }

    #[test]
    fn test_from_serde_json_error() {
        let json_err = serde_json::from_str::<serde_json::Value>("not json").unwrap_err();
        let pks_err: PksError = json_err.into();
        assert!(matches!(pks_err, PksError::JsonError(_)));
        assert!(pks_err.to_string().contains("JSON 序列化错误"));
    }

    #[test]
    fn test_from_io_error() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file gone");
        let pks_err: PksError = io_err.into();
        assert!(matches!(pks_err, PksError::IoError(_)));
        assert!(pks_err.to_string().contains("IO 错误"));
    }

    #[test]
    fn test_type_mismatch_fields() {
        let err = PksError::TypeMismatch {
            field: "score".into(),
            expected: "f64".into(),
            actual: "bool".into(),
        };
        match err {
            PksError::TypeMismatch { field, expected, actual } => {
                assert_eq!(field, "score");
                assert_eq!(expected, "f64");
                assert_eq!(actual, "bool");
            }
            _ => panic!("expected TypeMismatch variant"),
        }
    }

    #[test]
    fn test_pks_result_ok() {
        let result: PksResult<i32> = Ok(42);
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), 42);
    }

    #[test]
    fn test_pks_result_err() {
        let result: PksResult<i32> = Err(PksError::DatabaseError("fail".into()));
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("数据库错误"));
    }

    // ── 以下为追加的高质量测试 ──────────────────────────────────────

    #[test]
    fn test_from_emdb_error() {
        let emdb_err = emdb::Error::InvalidPath;
        let pks_err: PksError = emdb_err.into();
        assert!(matches!(pks_err, PksError::StorageError(_)));
        let msg = pks_err.to_string();
        assert!(msg.contains("存储引擎错误"));
        assert!(msg.contains("invalid nested path"));
    }

    #[test]
    fn test_debug_trait_output() {
        let err = PksError::InvalidOperation("test".into());
        let dbg = format!("{:?}", err);
        assert!(dbg.contains("InvalidOperation"));
        assert!(dbg.contains("test"));
    }

    #[test]
    fn test_debug_type_mismatch() {
        let err = PksError::TypeMismatch {
            field: "x".into(),
            expected: "i32".into(),
            actual: "String".into(),
        };
        let dbg = format!("{:?}", err);
        assert!(dbg.contains("TypeMismatch"));
        assert!(dbg.contains("x"));
        assert!(dbg.contains("i32"));
        assert!(dbg.contains("String"));
    }

    #[test]
    fn test_display_empty_message() {
        let err = PksError::InvalidOperation("".into());
        assert_eq!(err.to_string(), "无效的 DSQP 操作: ");
    }

    #[test]
    fn test_display_table_not_found_empty() {
        let err = PksError::TableNotFound("".into());
        assert_eq!(err.to_string(), "表不存在: ");
    }

    #[test]
    fn test_display_special_characters() {
        let err = PksError::ValidationError("line1\nline2\ttab".into());
        let msg = err.to_string();
        assert!(msg.contains("line1\nline2\ttab"));
    }

    #[test]
    fn test_display_unicode_message() {
        let err = PksError::StorageError("磁盘已满 🔥".into());
        assert_eq!(err.to_string(), "存储引擎错误: 磁盘已满 🔥");
    }

    #[test]
    fn test_display_long_message() {
        let long_msg = "x".repeat(10_000);
        let err = PksError::DatabaseError(long_msg.clone());
        let msg = err.to_string();
        assert!(msg.ends_with(&long_msg));
        assert!(msg.starts_with("数据库错误"));
    }

    #[test]
    fn test_error_propagation_with_question_mark() {
        fn inner_io_fail() -> PksResult<()> {
            let _f = std::fs::File::open("/nonexistent_path_that_does_not_exist_12345")?;
            Ok(())
        }
        let result = inner_io_fail();
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(err, PksError::IoError(_)));
        assert!(err.to_string().contains("IO 错误"));
    }

    #[test]
    fn test_error_propagation_json_with_question_mark() {
        fn inner_json_fail() -> PksResult<serde_json::Value> {
            let v: serde_json::Value = serde_json::from_str("{invalid")?;
            Ok(v)
        }
        let result = inner_json_fail();
        assert!(result.is_err());
        assert!(matches!(result.unwrap_err(), PksError::JsonError(_)));
    }

    #[test]
    fn test_different_variants_have_different_display_prefixes() {
        let errs: Vec<PksError> = vec![
            PksError::InvalidOperation("x".into()),
            PksError::TableNotFound("x".into()),
            PksError::FieldNotFound("x".into()),
            PksError::InvalidFilter("x".into()),
            PksError::ValidationError("x".into()),
            PksError::StorageError("x".into()),
            PksError::DatabaseError("x".into()),
            PksError::TransactionError("x".into()),
            PksError::TableDefinitionError("x".into()),
            PksError::JsonError("x".into()),
            PksError::IoError("x".into()),
            PksError::CapacityExceeded("x".into()),
            PksError::PermissionDenied("x".into()),
        ];
        let prefixes: Vec<String> = errs.iter().map(|e| {
            let s = e.to_string();
            let pos = s.find(": ").unwrap();
            s[..pos].to_string()
        }).collect();
        // 每个变体的前缀都应唯一
        for i in 0..prefixes.len() {
            for j in (i + 1)..prefixes.len() {
                assert_ne!(prefixes[i], prefixes[j],
                    "variant {} and {} share prefix '{}'", i, j, prefixes[i]);
            }
        }
    }

    #[test]
    fn test_pks_result_ok_with_different_types() {
        let r_str: PksResult<&str> = Ok("hello");
        assert_eq!(r_str.unwrap(), "hello");

        let r_vec: PksResult<Vec<i32>> = Ok(vec![1, 2, 3]);
        assert_eq!(r_vec.unwrap(), vec![1, 2, 3]);

        let r_unit: PksResult<()> = Ok(());
        assert!(r_unit.is_ok());
    }

    #[test]
    fn test_pks_result_err_all_variants() {
        // 确认每种变体都能通过 PksResult 返回
        let results: Vec<PksResult<()>> = vec![
            Err(PksError::InvalidOperation("a".into())),
            Err(PksError::TableNotFound("b".into())),
            Err(PksError::FieldNotFound("c".into())),
            Err(PksError::InvalidFilter("d".into())),
            Err(PksError::ValidationError("e".into())),
            Err(PksError::StorageError("f".into())),
            Err(PksError::DatabaseError("g".into())),
            Err(PksError::TransactionError("h".into())),
            Err(PksError::TableDefinitionError("i".into())),
            Err(PksError::JsonError("j".into())),
            Err(PksError::IoError("k".into())),
            Err(PksError::CapacityExceeded("l".into())),
            Err(PksError::PermissionDenied("m".into())),
        ];
        assert!(results.iter().all(|r| r.is_err()));
    }

    #[test]
    fn test_type_mismatch_display_with_identical_values() {
        let err = PksError::TypeMismatch {
            field: "id".into(),
            expected: "String".into(),
            actual: "String".into(),
        };
        // 虽然 expected == actual，仍然正常格式化
        let msg = err.to_string();
        assert_eq!(msg, "类型不匹配: 字段 id 期望 String, 得到 String");
    }

    #[test]
    fn test_error_as_dyn_std_error() {
        let err = PksError::TransactionError("timeout".into());
        let dyn_err: &dyn std::error::Error = &err;
        assert_eq!(dyn_err.to_string(), "事务错误: timeout");
    }
}
