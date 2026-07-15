//! protocol/response_error_code.rs 反序列化 + 向后兼容别名加固测试
//!
//! 对标源文件：src/protocol/response_error_code.rs 的 from_str() / Serialize / Deserialize。
//! 定位：既有 protocol_error_code_tests 已覆盖 as_str()/retryable() 全臂；**from_str 的别名
//! 兼容路径（snake_case / PascalCase / legacy 别名 / Unknown 保留）此前 0% 覆盖**。
//!
//! 加固要点（test-quality-hardening 7 步）：
//! - 步骤 B：覆盖 from_str 全部分支（标准码 / snake / Pascal / legacy 别名 / Unknown 兜底）
//! - 步骤 C：serde 往返不变量（已知码与 Unknown 均可逆）
//! - 步骤 D：别名表驱动参数化（铁律 22）
//! - 步骤 G：PR6 契约——未知码保留原值，不静默降级 InternalError

use pks_db::protocol::response_error_code::DsqpErrorCode;
use serde_json;

/// 通过反序列化触发私有的 from_str（from_str 是 Deserialize 的实现细节）。
fn decode(s: &str) -> DsqpErrorCode {
    serde_json::from_str::<DsqpErrorCode>(&format!("\"{s}\"")).expect("合法字符串应反序列化")
}

// ===========================================================================
// 标准码：SCREAMING_SNAKE_CASE 双向往返
// ===========================================================================

#[test]
fn screaming_snake_codes_roundtrip_through_serde() {
    // Arrange — 抽样覆盖 4xx / 5xx / 协商码各类
    let codes = [
        DsqpErrorCode::TableNotFound,
        DsqpErrorCode::InvalidFilter,
        DsqpErrorCode::DuplicateKey,
        DsqpErrorCode::SsrfBlocked,
        DsqpErrorCode::TransactionConflict,
        DsqpErrorCode::RateLimited,
        DsqpErrorCode::EngineError,
        DsqpErrorCode::CacheStale,
        DsqpErrorCode::InternalError,
    ];

    for code in codes {
        // Act — 序列化再反序列化
        let json = serde_json::to_string(&code).expect("序列化");
        let back: DsqpErrorCode = serde_json::from_str(&json).expect("反序列化");

        // Assert — 往返等价
        assert_eq!(back, code, "标准码 serde 往返应等价（{json}）");
        // json 形如 "TABLE_NOT_FOUND"
        assert!(
            json.starts_with('"') && json.ends_with('"'),
            "应序列化为字符串"
        );
    }
}

// ===========================================================================
// 向后兼容别名（步骤 D 表驱动）
// ===========================================================================

/// snake_case 别名解析到正确变体。
#[test]
fn snake_case_legacy_aliases_resolve() {
    let cases: &[(&str, DsqpErrorCode)] = &[
        ("table_not_found", DsqpErrorCode::TableNotFound),
        ("field_not_found", DsqpErrorCode::FieldNotFound),
        ("invalid_filter", DsqpErrorCode::InvalidFilter),
        ("not_null_violation", DsqpErrorCode::NotNullViolation),
        ("foreign_key_violation", DsqpErrorCode::ForeignKeyViolation),
        ("transaction_not_found", DsqpErrorCode::TransactionNotFound),
        ("transaction_conflict", DsqpErrorCode::TransactionConflict),
        ("transaction_timeout", DsqpErrorCode::TransactionTimeout),
        ("capacity_exceeded", DsqpErrorCode::CapacityExceeded),
        ("internal_error", DsqpErrorCode::InternalError),
        ("invalid_request", DsqpErrorCode::InvalidRequest),
    ];
    for (alias, expect) in cases {
        assert_eq!(
            decode(alias),
            *expect,
            "snake 别名 {alias} 应解析为 {expect:?}"
        );
    }
}

/// PascalCase 别名解析到正确变体。
#[test]
fn pascal_case_legacy_aliases_resolve() {
    let cases: &[(&str, DsqpErrorCode)] = &[
        ("TableNotFound", DsqpErrorCode::TableNotFound),
        ("FieldNotFound", DsqpErrorCode::FieldNotFound),
        ("InvalidFilter", DsqpErrorCode::InvalidFilter),
        ("TypeMismatch", DsqpErrorCode::InvalidType),
        ("ValidationFailed", DsqpErrorCode::MissingRequired),
        ("UniqueViolation", DsqpErrorCode::DuplicateKey),
        ("NotNullViolation", DsqpErrorCode::NotNullViolation),
        ("ForeignKeyViolation", DsqpErrorCode::ForeignKeyViolation),
        ("TransactionNotFound", DsqpErrorCode::TransactionNotFound),
        ("TransactionConflict", DsqpErrorCode::TransactionConflict),
        ("TransactionTimeout", DsqpErrorCode::TransactionTimeout),
        ("StorageError", DsqpErrorCode::EngineError),
        ("PermissionDenied", DsqpErrorCode::ActionNotAllowed),
        ("InvalidOperation", DsqpErrorCode::OperationNotSupported),
        ("InvalidRequest", DsqpErrorCode::InvalidRequest),
        ("CapacityExceeded", DsqpErrorCode::CapacityExceeded),
        ("InternalError", DsqpErrorCode::InternalError),
    ];
    for (alias, expect) in cases {
        assert_eq!(
            decode(alias),
            *expect,
            "Pascal 别名 {alias} 应解析为 {expect:?}"
        );
    }
}

/// 语义重映射的 legacy 别名（旧码 → 新变体，非简单大小写转换）。
#[test]
fn semantic_legacy_aliases_remap_correctly() {
    // Arrange — 这些别名映射到不同名的变体（最易出错的兼容路径）
    let cases: &[(&str, DsqpErrorCode)] = &[
        ("type_mismatch", DsqpErrorCode::InvalidType),
        ("TypeMismatch", DsqpErrorCode::InvalidType),
        ("validation_failed", DsqpErrorCode::MissingRequired),
        ("ValidationFailed", DsqpErrorCode::MissingRequired),
        ("unique_violation", DsqpErrorCode::DuplicateKey),
        ("UniqueViolation", DsqpErrorCode::DuplicateKey),
        ("storage_error", DsqpErrorCode::EngineError),
        ("StorageError", DsqpErrorCode::EngineError),
        ("permission_denied", DsqpErrorCode::ActionNotAllowed),
        ("PermissionDenied", DsqpErrorCode::ActionNotAllowed),
        ("invalid_operation", DsqpErrorCode::OperationNotSupported),
        ("InvalidOperation", DsqpErrorCode::OperationNotSupported),
    ];

    for (alias, expect) in cases {
        assert_eq!(
            decode(alias),
            *expect,
            "语义别名 {alias} 应重映射为 {expect:?}"
        );
    }
}

// ===========================================================================
// PR6 契约：未知码保留原值（步骤 G，禁止静默降级 InternalError）
// ===========================================================================

/// 未知错误码字符串 → Unknown(原值)，不降级为 InternalError。
#[test]
fn unknown_code_preserves_original_string() {
    for raw in ["FUTURE_CODE_999", "some.weird::code", "NEW_ERROR_v2"] {
        let decoded = decode(raw);
        match &decoded {
            DsqpErrorCode::Unknown(s) => assert_eq!(s, raw, "未知码原值应保留"),
            other => panic!("未知码 {raw} 应保留为 Unknown，实际降级为 {other:?}"),
        }
        // as_str 应回到原字符串
        assert_eq!(decoded.as_str(), raw, "Unknown.as_str 应返回原值");
    }
}

/// Unknown 往返：Unknown("X") 序列化 → 反序列化 → Unknown("X")。
#[test]
fn unknown_variant_serde_roundtrip_preserves_payload() {
    let original = DsqpErrorCode::Unknown("CUSTOM_PAYLOAD".into());

    let json = serde_json::to_string(&original).expect("序列化 Unknown");
    let back: DsqpErrorCode = serde_json::from_str(&json).expect("反序列化");

    assert_eq!(back, original, "Unknown 往返应保留 payload");
    assert_eq!(back.as_str(), "CUSTOM_PAYLOAD");
}

// ===========================================================================
// 大小写敏感性（契约边界）
// ===========================================================================

/// 标准码大小写敏感：lowercase 不应被识别为标准码（落入 Unknown 兜底）。
#[test]
fn standard_codes_are_case_sensitive_lowercase_falls_to_unknown() {
    // "table_not_found" 是 legacy 别名 → TableNotFound（已覆盖）；
    // 但纯小写无别名映射的（如 "engine_error" 无 legacy 别名）应 → Unknown
    let decoded = decode("engine_error");
    // from_str 无 "engine_error" legacy 别名 → Unknown 兜底
    match decoded {
        DsqpErrorCode::Unknown(s) => assert_eq!(s, "engine_error"),
        other => panic!("无别名的 lowercase 应兜底 Unknown，实际 {other:?}"),
    }
}
