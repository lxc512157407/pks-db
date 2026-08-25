//! protocol::operation + operation_helpers DSQP 操作枚举覆盖测试
//!
//! 覆盖：
//!   - `src/protocol/operation.rs` — `DsqpOperation` 枚举（62 变体）
//!      · PartialEq / Clone / Display
//!      · `DsqpOperation::all_operation_names()`
//!   - `src/protocol/operation_helpers.rs` — `FromStr for DsqpOperation`
//!      · 基础 CRUD + 向量搜索 + Agent Memory 解析
//!      · snake_case 别名兼容
//!      · 未知操作名返回 Err
//!
//! 覆盖维度（抽样代表变体，非穷举 62 变体）：
//!   1. 代表变体构造 + Display + PartialEq
//!   2. FromStr 正向解析（基础 CRUD / 搜索 / 事务 / 去重）
//!   3. FromStr 别名兼容（vector_search / text_search / hybrid_search）
//!   4. FromStr 大小写容错
//!   5. FromStr 未知操作名返回 Err
//!   6. all_operation_names() 包含关键操作
//!   7. Clone 独立性
//!   8. serde JSON 往返（含 rename alias）

use pks_db::protocol::DsqpOperation;
use std::str::FromStr;

// =============================================================================
// 一、变体构造 + Display
// =============================================================================

/// 基础 CRUD 变体 Display 为小写单词（无下划线）。
#[test]
fn display_basic_crud_is_lowercase_single_word() {
    assert_eq!(DsqpOperation::Select.to_string(), "select");
    assert_eq!(DsqpOperation::Insert.to_string(), "insert");
    assert_eq!(DsqpOperation::Upsert.to_string(), "upsert");
    assert_eq!(DsqpOperation::Update.to_string(), "update");
    assert_eq!(DsqpOperation::Delete.to_string(), "delete");
}

/// 多词变体 Display 为 underscore 分隔的小写。
#[test]
fn display_multi_word_variants() {
    assert_eq!(DsqpOperation::DedupCheck.to_string(), "dedup_check");
    assert_eq!(DsqpOperation::GraphAddEdge.to_string(), "graph_add_edge");
    assert_eq!(DsqpOperation::AltIndexBuild.to_string(), "alt_index_build");
}

/// VectorSearch 等特例 Display 无下划线（serde rename 匹配）。
#[test]
fn display_special_serde_variants_no_underscore() {
    assert_eq!(DsqpOperation::VectorSearch.to_string(), "vectorsearch");
    assert_eq!(DsqpOperation::TextSearch.to_string(), "textsearch");
    assert_eq!(DsqpOperation::HybridSearch.to_string(), "hybridsearch");
    assert_eq!(DsqpOperation::DiskAnnSearch.to_string(), "diskann_search");
}

// =============================================================================
// 二、PartialEq
// =============================================================================

/// 同变体相等。
#[test]
fn partial_eq_same_variant_equal() {
    assert_eq!(DsqpOperation::Select, DsqpOperation::Select);
    assert_eq!(DsqpOperation::VectorSearch, DsqpOperation::VectorSearch);
    assert_eq!(DsqpOperation::DropTable, DsqpOperation::DropTable);
}

/// 不同变体不相等。
#[test]
fn partial_eq_different_variants_not_equal() {
    assert_ne!(DsqpOperation::Select, DsqpOperation::Insert);
    assert_ne!(DsqpOperation::Begin, DsqpOperation::Commit);
    assert_ne!(DsqpOperation::VectorSearch, DsqpOperation::TextSearch);
}

// =============================================================================
// 三、FromStr — 正向解析
// =============================================================================

/// FromStr 基础 CRUD 正向解析。
#[test]
fn from_str_parses_basic_crud() {
    assert_eq!(
        DsqpOperation::from_str("select").unwrap(),
        DsqpOperation::Select
    );
    assert_eq!(
        DsqpOperation::from_str("insert").unwrap(),
        DsqpOperation::Insert
    );
    assert_eq!(
        DsqpOperation::from_str("delete").unwrap(),
        DsqpOperation::Delete
    );
}

/// FromStr 搜索操作正向解析。
#[test]
fn from_str_parses_search_operations() {
    assert_eq!(
        DsqpOperation::from_str("vectorsearch").unwrap(),
        DsqpOperation::VectorSearch
    );
    assert_eq!(
        DsqpOperation::from_str("textsearch").unwrap(),
        DsqpOperation::TextSearch
    );
    assert_eq!(
        DsqpOperation::from_str("hybridsearch").unwrap(),
        DsqpOperation::HybridSearch
    );
}

/// FromStr Agent Memory 操作。
#[test]
fn from_str_parses_agent_memory_operations() {
    assert_eq!(
        DsqpOperation::from_str("observe").unwrap(),
        DsqpOperation::Observe
    );
    assert_eq!(
        DsqpOperation::from_str("remember").unwrap(),
        DsqpOperation::Remember
    );
    assert_eq!(
        DsqpOperation::from_str("recall").unwrap(),
        DsqpOperation::Recall
    );
    assert_eq!(
        DsqpOperation::from_str("forget").unwrap(),
        DsqpOperation::Forget
    );
}

/// FromStr 事务操作。
#[test]
fn from_str_parses_transaction_operations() {
    assert_eq!(
        DsqpOperation::from_str("begin").unwrap(),
        DsqpOperation::Begin
    );
    assert_eq!(
        DsqpOperation::from_str("commit").unwrap(),
        DsqpOperation::Commit
    );
    assert_eq!(
        DsqpOperation::from_str("rollback").unwrap(),
        DsqpOperation::Rollback
    );
    assert_eq!(
        DsqpOperation::from_str("saga").unwrap(),
        DsqpOperation::Saga
    );
}

/// FromStr 去重/图/ALT-Index 操作。
#[test]
fn from_str_parses_dedup_graph_alt() {
    assert_eq!(
        DsqpOperation::from_str("dedup_check").unwrap(),
        DsqpOperation::DedupCheck
    );
    assert_eq!(
        DsqpOperation::from_str("graph_add_edge").unwrap(),
        DsqpOperation::GraphAddEdge
    );
    assert_eq!(
        DsqpOperation::from_str("alt_index_build").unwrap(),
        DsqpOperation::AltIndexBuild
    );
}

// =============================================================================
// 四、FromStr — 别名兼容
// =============================================================================

/// snake_case 别名兼容：vector_search → VectorSearch。
#[test]
fn from_str_aliases_vector_search() {
    assert_eq!(
        DsqpOperation::from_str("vector_search").unwrap(),
        DsqpOperation::VectorSearch
    );
    assert_eq!(
        DsqpOperation::from_str("text_search").unwrap(),
        DsqpOperation::TextSearch
    );
    assert_eq!(
        DsqpOperation::from_str("hybrid_search").unwrap(),
        DsqpOperation::HybridSearch
    );
}

// =============================================================================
// 五、FromStr — 大小写容错
// =============================================================================

/// FromStr 使用 to_lowercase，大小写均合法。
#[test]
fn from_str_case_insensitive() {
    assert_eq!(
        DsqpOperation::from_str("SELECT").unwrap(),
        DsqpOperation::Select
    );
    assert_eq!(
        DsqpOperation::from_str("Select").unwrap(),
        DsqpOperation::Select
    );
    assert_eq!(
        DsqpOperation::from_str("DROP_TABLE").unwrap(),
        DsqpOperation::DropTable
    );
    assert_eq!(
        DsqpOperation::from_str("Begin").unwrap(),
        DsqpOperation::Begin
    );
}

// =============================================================================
// 六、FromStr — 错误路径
// =============================================================================

/// 未知操作名返回 Err(String)。
#[test]
fn from_str_unknown_operation_returns_err() {
    assert!(DsqpOperation::from_str("nonexistent_op").is_err());
    assert!(DsqpOperation::from_str("").is_err());
    assert!(DsqpOperation::from_str("  ").is_err());
}

/// 错误消息应包含操作名。
#[test]
fn from_str_error_message_contains_operation_name() {
    let err = DsqpOperation::from_str("bogus").unwrap_err();
    assert!(err.contains("bogus"), "错误消息应包含操作名, 实际: {}", err);
}

// =============================================================================
// 七、all_operation_names()
// =============================================================================

/// all_operation_names() 返回非空列表，且包含基础操作。
#[test]
fn all_operation_names_contains_basic_operations() {
    let names = DsqpOperation::all_operation_names();
    assert!(!names.is_empty(), "all_operation_names 不应为空");
    assert!(names.contains(&"select"));
    assert!(names.contains(&"insert"));
    assert!(names.contains(&"delete"));
    assert!(names.contains(&"drop_table"));
    assert!(names.contains(&"metrics"));
}

/// 所有名称与 FromStr 往返一致。
#[test]
fn all_operation_names_from_str_roundtrip() {
    for name in DsqpOperation::all_operation_names() {
        let op = DsqpOperation::from_str(name).unwrap_or_else(|_| panic!("FromStr 失败: {}", name));
        let display = op.to_string();
        // 特例：无下划线变体
        let expected_display = match name {
            "vector_search" => "vectorsearch",
            "text_search" => "textsearch",
            "hybrid_search" => "hybridsearch",
            "disk_ann_search" => "diskann_search",
            _ => name,
        };
        assert_eq!(
            display, expected_display,
            "Display 不匹配: FromStr({}) → {:?} → Display({})",
            name, op, display
        );
    }
}

// =============================================================================
// 八、Clone
// =============================================================================

/// Clone 保持相等。
#[test]
fn clone_preserves_equality() {
    let original = DsqpOperation::VectorStats;
    let cloned = original.clone();
    assert_eq!(original, cloned);
}

// =============================================================================
// 九、serde JSON 往返
// =============================================================================

/// serde 序列化为 snake_case 字符串。
#[test]
fn serde_json_select_roundtrip() {
    let op = DsqpOperation::Select;
    let json = serde_json::to_string(&op).expect("序列化失败");
    assert_eq!(json, "\"select\"");
    let back: DsqpOperation = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(op, back);
}

/// VectorSearch serde rename: "vectorsearch"（非 "vector_search"）。
#[test]
fn serde_json_vectorsearch_rename_to_vectorsearch_no_underscore() {
    let op = DsqpOperation::VectorSearch;
    let json = serde_json::to_string(&op).expect("序列化失败");
    assert_eq!(json, "\"vectorsearch\"");
}

/// alias 兼容：反序列化 "vector_search" → VectorSearch。
#[test]
fn serde_json_deserialize_alias_vector_search_to_vectorsearch() {
    let op: DsqpOperation = serde_json::from_str("\"vector_search\"").expect("alias 反序列化失败");
    assert_eq!(op, DsqpOperation::VectorSearch);
}

/// 多词去重操作往返。
#[test]
fn serde_json_dedup_check_roundtrip() {
    let op = DsqpOperation::DedupCheck;
    let json = serde_json::to_string(&op).expect("序列化失败");
    // snake_case 映射 DedupCheck → dedup_check
    assert_eq!(json, "\"dedup_check\"");
    let back: DsqpOperation = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(op, back);
}
