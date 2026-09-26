use super::*;

use crate::protocol_types::request::DsqpRequest;



// =========================================================================

// Stage 1: Coverage - Macro-generated code completeness

// =========================================================================



// ── plan35 版本协商（spec §10.3.3）──



/// 当前版本常量与支持集末位一致（防止两处漂移）

#[test]

fn current_version_is_last_of_supported_set() {

    let last = DsqpOperation::SUPPORTED_PROTOCOL_VERSIONS

        .last()

        .copied()

        .expect("支持集非空");

    assert_eq!(

        DsqpOperation::SUPPORTED_PROTOCOL_VERSION,

        last,

        "SUPPORTED_PROTOCOL_VERSION 必须是支持集的最新版本"

    );

}



/// None = 未声明 → 放行（按当前版本处理）

#[test]

fn undeclared_version_passes() {

    assert!(DsqpOperation::validate_protocol_version(None).is_ok());

}



/// 支持集内声明（1.0 初始版本 + 当前 1.6）→ 放行

#[test]

fn declared_supported_versions_pass() {

    for v in DsqpOperation::SUPPORTED_PROTOCOL_VERSIONS {

        assert!(

            DsqpOperation::validate_protocol_version(Some(v)).is_ok(),

            "声明 {v} 应放行"

        );

    }

}



/// 更高版本/非法格式 → 拒绝且错误消息含支持集（客户端可自愈）

#[test]

fn declared_unsupported_versions_rejected_with_selfhealing_message() {

    for bad in ["9.9", "2.0", "1.7", "abc", ""] {

        let err = DsqpOperation::validate_protocol_version(Some(bad))

            .expect_err(&format!("声明 {bad:?} 应拒绝"));

        assert!(

            err.contains("1.6"),

            "错误消息应含当前版本供客户端自愈，实际：{err}"

        );

    }

}



/// supported_operations（宏派生）非空且覆盖 spec §2.0 速查表的 10 个

/// 高层操作。速查表把 **MCP 路由面动作**与 **DSQP wire 原子操作**混列——

/// plan35 对账钉死的分层映射（tools_route.rs 路由表 ↔ 宏清单）：

/// `query`→Select 别名 / `transact`→saga+pipeline / `memory`→

/// remember+recall+forget / `watch`→observe+subscribe / `graph`→

/// graph_* 族；其余 5 个为直接 wire 名。

#[test]

fn all_operation_names_covers_spec_table() {

    let names = DsqpOperation::all_operation_names();

    assert!(!names.is_empty(), "宏派生操作清单非空");

    let require_all = |family: &[&str]| {

        for op in family {

            assert!(

                names.contains(op),

                "spec §2.0 操作族 `{family:?}` 的 wire 操作 `{op}` 不在宏派生清单中"

            );

        }

    };

    require_all(&["insert"]);

    require_all(&["update"]);

    require_all(&["delete"]);

    require_all(&["actuate"]);

    require_all(&["admin"]);

    // query ≡ Select（wire 别名）：FromStr 语义存在性

    assert!(

        "query".parse::<DsqpOperation>().is_ok(),

        "spec §2.0 操作 `query` 应可解析（Select 别名）"

    );

    require_all(&["saga", "pipeline"]); // transact 族

    require_all(&["remember", "recall", "forget"]); // memory 族

    require_all(&["observe", "subscribe"]); // watch 族

    require_all(&["graph_add_edge"]); // graph 族（代表性 wire 名）

}



/// wire 兼容：protocol_version 字段 skip_serializing_if —— 未声明时

/// DsqpRequest 序列化不含该键（旧客户端/旧服务端互操作零破坏）

#[test]

fn undeclared_protocol_version_absent_from_wire() {

    let req = DsqpRequest {

        operation: DsqpOperation::Select,

        table: "t".into(),

        ..Default::default()

    };

    let s = serde_json::to_string(&req).expect("序列化应成功");

    assert!(

        !s.contains("protocol_version"),

        "未声明版本时 wire 不得出现 protocol_version 键，实际：{s}"

    );

}



/// wire 往返：声明版本 → 序列化含该键 → 反序列化还原

#[test]

fn declared_protocol_version_roundtrips() {

    let req = DsqpRequest {

        operation: DsqpOperation::Select,

        table: "t".into(),

        protocol_version: Some("1.0".into()),

        ..Default::default()

    };

    let s = serde_json::to_string(&req).expect("序列化应成功");

    assert!(s.contains("\"protocol_version\":\"1.0\""), "实际：{s}");

    let back: DsqpRequest = serde_json::from_str(&s).expect("反序列化应成功");

    assert_eq!(back.protocol_version.as_deref(), Some("1.0"));

}



#[test]

fn all_operation_names_completeness() {

    let names = DsqpOperation::all_operation_names();

    // Verify all names are unique

    let unique_names: std::collections::HashSet<_> = names.iter().collect();

    assert_eq!(

        unique_names.len(),

        names.len(),

        "All operation names should be unique"

    );



    // Verify all names are lowercase snake_case or special formats

    for name in &names {

        assert!(!name.is_empty(), "Operation name should not be empty");

        assert!(

            name.len() <= 25,

            "Operation name should be reasonable length, got '{}' (len {})",

            name,

            name.len()

        );

    }

}



#[test]

fn display_coverage_all_variants() {

    // Test every single operation variant to ensure Display branches are covered

    let operations = vec![

        // Core CRUD

        DsqpOperation::Select,

        DsqpOperation::Insert,

        DsqpOperation::Upsert,

        DsqpOperation::Update,

        DsqpOperation::Delete,

        // Bulk operations

        DsqpOperation::BulkInsert,

        DsqpOperation::BulkUpsert,

        DsqpOperation::Aggregate,

        // Search operations

        DsqpOperation::VectorSearch,

        DsqpOperation::TextSearch,

        DsqpOperation::HybridSearch,

        // Knowledge graph

        DsqpOperation::Observe,

        DsqpOperation::Actuate,

        DsqpOperation::Subscribe,

        DsqpOperation::Remember,

        DsqpOperation::Recall,

        DsqpOperation::Forget,

        DsqpOperation::Saga,

        DsqpOperation::Pipeline,

        DsqpOperation::Call,

        // Transactions

        DsqpOperation::Begin,

        DsqpOperation::Commit,

        DsqpOperation::Rollback,

        // Deduplication

        DsqpOperation::DedupCheck,

        DsqpOperation::DedupFind,

        // Graph operations

        DsqpOperation::GraphAddEdge,

        DsqpOperation::GraphQueryEdge,

        DsqpOperation::GraphQueryDegree,

        DsqpOperation::GraphTopNodes,

        DsqpOperation::GraphMatch,

        DsqpOperation::GraphKhop,

        DsqpOperation::GraphShortestPath,

        DsqpOperation::GraphPageRank,

        // ALT-Index + CAMAL

        DsqpOperation::AltIndexBuild,

        DsqpOperation::AltIndexLookup,

        DsqpOperation::AltIndexStats,

        DsqpOperation::CamalTune,

        DsqpOperation::CamalStatus,

        // Knowledge graph

        DsqpOperation::KgAddTriple,

        DsqpOperation::KgQuery,

        DsqpOperation::KgPathQuery,

        DsqpOperation::KgTransitiveClosure,

        DsqpOperation::KgForwardReason,

        DsqpOperation::KgStats,

        // Columnar

        DsqpOperation::ColumnarCreate,

        DsqpOperation::ColumnarInsert,

        DsqpOperation::ColumnarScan,

        DsqpOperation::ColumnarAggregate,

        DsqpOperation::ColumnarFilter,

        // Auto-Embed + GraphRAG

        DsqpOperation::AutoEmbedConfig,

        DsqpOperation::AutoEmbedStatus,

        DsqpOperation::AutoEmbed,

        DsqpOperation::GraphRagInsert,

        DsqpOperation::GraphRagSearch,

        DsqpOperation::GraphRagCommunities,

        DsqpOperation::GraphRagBatchSearch,

        // v5.0: Spatial (R-Tree)

        DsqpOperation::SpatialSearch,

        DsqpOperation::SpatialKnn,

        DsqpOperation::SpatialBuildIndex,

        DsqpOperation::SpatialPersist,

        // DiskANN

        DsqpOperation::DiskAnnSearch,

        // Backup/Restore

        DsqpOperation::Backup,

        DsqpOperation::Restore,

        // Index maintenance

        DsqpOperation::VectorCompact,

        DsqpOperation::VectorRangeSearch,

        DsqpOperation::DedupVector,

        // v3.8 operations

        DsqpOperation::BatchVectorSearch,

        DsqpOperation::VectorMerge,

        DsqpOperation::VectorStats,

        DsqpOperation::CreateView,

        DsqpOperation::DropView,

        DsqpOperation::QueryView,

        // DDL and monitoring

        DsqpOperation::DropTable,

        DsqpOperation::Metrics,

    ];



    // Verify Display works for all operations

    for op in operations {

        let display_str = op.to_string();

        assert!(

            !display_str.is_empty(),

            "Display should not return empty string for {:?}",

            op

        );

        assert!(

            display_str.len() <= 25,

            "Display output should be reasonable length"

        );

    }

}



#[test]

fn display_vs_all_operation_names_consistency() {

    let names = DsqpOperation::all_operation_names();



    // Test that all operation names match Display output

    let operations = vec![

        DsqpOperation::Select,

        DsqpOperation::Insert,

        DsqpOperation::Upsert,

        DsqpOperation::Update,

        DsqpOperation::Delete,

        DsqpOperation::BulkInsert,

        DsqpOperation::BulkUpsert,

        DsqpOperation::Aggregate,

        DsqpOperation::VectorSearch,

        DsqpOperation::TextSearch,

        DsqpOperation::HybridSearch,

        DsqpOperation::Observe,

        DsqpOperation::Actuate,

        DsqpOperation::Subscribe,

        DsqpOperation::Remember,

        DsqpOperation::Recall,

        DsqpOperation::Forget,

        DsqpOperation::Saga,

        DsqpOperation::Pipeline,

        DsqpOperation::Call,

        DsqpOperation::Begin,

        DsqpOperation::Commit,

        DsqpOperation::Rollback,

        DsqpOperation::DedupCheck,

        DsqpOperation::DedupFind,

        DsqpOperation::GraphAddEdge,

        DsqpOperation::GraphQueryEdge,

        DsqpOperation::GraphQueryDegree,

        DsqpOperation::GraphTopNodes,

        DsqpOperation::GraphMatch,

        DsqpOperation::GraphKhop,

        DsqpOperation::GraphShortestPath,

        DsqpOperation::GraphPageRank,

        DsqpOperation::AltIndexBuild,

        DsqpOperation::AltIndexLookup,

        DsqpOperation::AltIndexStats,

        DsqpOperation::CamalTune,

        DsqpOperation::CamalStatus,

        DsqpOperation::KgAddTriple,

        DsqpOperation::KgQuery,

        DsqpOperation::KgPathQuery,

        DsqpOperation::KgTransitiveClosure,

        DsqpOperation::KgForwardReason,

        DsqpOperation::KgStats,

        DsqpOperation::ColumnarCreate,

        DsqpOperation::ColumnarInsert,

        DsqpOperation::ColumnarScan,

        DsqpOperation::ColumnarAggregate,

        DsqpOperation::ColumnarFilter,

        DsqpOperation::AutoEmbedConfig,

        DsqpOperation::AutoEmbedStatus,

        DsqpOperation::AutoEmbed,

        DsqpOperation::GraphRagInsert,

        DsqpOperation::GraphRagSearch,

        DsqpOperation::GraphRagCommunities,

        DsqpOperation::GraphRagBatchSearch,

        // v5.0: Spatial (R-Tree)

        DsqpOperation::SpatialSearch,

        DsqpOperation::SpatialKnn,

        DsqpOperation::SpatialBuildIndex,

        DsqpOperation::SpatialPersist,

        DsqpOperation::DiskAnnSearch,

        DsqpOperation::Backup,

        DsqpOperation::Restore,

        DsqpOperation::VectorCompact,

        DsqpOperation::VectorRangeSearch,

        DsqpOperation::DedupVector,

        DsqpOperation::BatchVectorSearch,

        DsqpOperation::VectorMerge,

        DsqpOperation::VectorStats,

        DsqpOperation::CreateView,

        DsqpOperation::DropView,

        DsqpOperation::QueryView,

        DsqpOperation::DropTable,

        DsqpOperation::Metrics,

    ];



    for op in operations {

        let display_str = op.to_string();

        let display_str_ref: &str = display_str.as_ref();

        assert!(

            names.contains(&display_str_ref),

            "Display output '{}' not found in all_operation_names() for {:?}",

            display_str,

            op

        );

    }

}



#[test]

fn requires_table_all_operations() {

    // Test requires_table() for all operations to ensure branch coverage

    let requires_table = vec![

        (DsqpOperation::Select, true),

        (DsqpOperation::Insert, true),

        (DsqpOperation::Upsert, true),

        (DsqpOperation::Update, true),

        (DsqpOperation::Delete, true),

        (DsqpOperation::BulkInsert, true),

        (DsqpOperation::BulkUpsert, true),

        (DsqpOperation::Aggregate, true),

        (DsqpOperation::VectorSearch, true),

        (DsqpOperation::TextSearch, true),

        (DsqpOperation::HybridSearch, true),

        (DsqpOperation::Saga, true),

        (DsqpOperation::Pipeline, true),

    ];



    let no_table_required = vec![

        (DsqpOperation::Begin, false),

        (DsqpOperation::Commit, false),

        (DsqpOperation::Rollback, false),

        (DsqpOperation::Backup, false),

        (DsqpOperation::Restore, false),

        (DsqpOperation::Metrics, false),

        (DsqpOperation::DropTable, false),

        (DsqpOperation::Admin, false),

        // plan35 修正（2026-09-06）：以下各操作挪入本组——实现侧排除名单

        // 与 §注释（spec wire 上本就不带 table 字段：watch 订阅以

        // action+since 工作、memory 作用域、graph 节点是字符串 ID、

        // actuate/call 为 target/action 参数化动作）自诞生即如此，本测试

        // 此前误放 requires_table 组（pre-existing 红，实现有设计注释

        // 背书，断言错）。

        (DsqpOperation::Remember, false),

        (DsqpOperation::Recall, false),

        (DsqpOperation::Forget, false),

        (DsqpOperation::Observe, false),

        (DsqpOperation::Subscribe, false),

        (DsqpOperation::GraphAddEdge, false),

        (DsqpOperation::GraphQueryEdge, false),

        (DsqpOperation::GraphQueryDegree, false),

        (DsqpOperation::GraphTopNodes, false),

        (DsqpOperation::KgAddTriple, false),

        (DsqpOperation::KgQuery, false),

        (DsqpOperation::KgPathQuery, false),

        (DsqpOperation::KgTransitiveClosure, false),

        (DsqpOperation::KgForwardReason, false),

        (DsqpOperation::KgStats, false),

        (DsqpOperation::Actuate, false),

        (DsqpOperation::Call, false),

    ];



    for (op, expected) in requires_table {

        assert_eq!(

            op.requires_table(),

            expected,

            "requires_table() failed for {:?}",

            op

        );

    }



    for (op, expected) in no_table_required {

        assert_eq!(

            op.requires_table(),

            expected,

            "requires_table() failed for {:?}",

            op

        );

    }

}



#[test]

fn serde_special_rename_coverage() {

    // Test serde special rename coverage for VectorSearch, TextSearch, HybridSearch, DiskAnnSearch

    let operations_with_special_rename = vec![

        DsqpOperation::VectorSearch,

        DsqpOperation::TextSearch,

        DsqpOperation::HybridSearch,

        DsqpOperation::DiskAnnSearch,

    ];



    for op in operations_with_special_rename {

        // Verify serialization works

        let serialized = serde_json::to_string(&op).unwrap();

        assert!(!serialized.is_empty(), "Serialization failed for {:?}", op);



        // Verify deserialization works with both forms

        let display_name = op.to_string();

        let deserialized_from_display: DsqpOperation =

            serde_json::from_str(&format!("\"{}\"", display_name)).unwrap();

        assert_eq!(

            deserialized_from_display, op,

            "Deserialization from display name failed for {:?}",

            op

        );

    }

}



#[test]

fn serde_alias_coverage() {

    // Test serde alias coverage for backward compatibility

    let alias_tests = vec![

        ("vectorsearch", DsqpOperation::VectorSearch),

        ("vector_search", DsqpOperation::VectorSearch),

        ("textsearch", DsqpOperation::TextSearch),

        ("text_search", DsqpOperation::TextSearch),

        ("hybridsearch", DsqpOperation::HybridSearch),

        ("hybrid_search", DsqpOperation::HybridSearch),

        ("diskann_search", DsqpOperation::DiskAnnSearch),

        ("disk_ann_search", DsqpOperation::DiskAnnSearch),

    ];



    for (alias_str, expected_op) in alias_tests {

        let deserialized: DsqpOperation =

            serde_json::from_str(&format!("\"{}\"", alias_str)).unwrap();

        assert_eq!(

            deserialized, expected_op,

            "Alias '{}' should deserialize to {:?}",

            alias_str, expected_op

        );

    }

}



#[test]

fn display_format_consistency() {

    // Test that Display output follows expected formatting rules

    let special_formats = vec![

        (DsqpOperation::VectorSearch, "vectorsearch"), // No underscore

        (DsqpOperation::TextSearch, "textsearch"),     // No underscore

        (DsqpOperation::HybridSearch, "hybridsearch"), // No underscore

        (DsqpOperation::DiskAnnSearch, "diskann_search"), // Special case

    ];



    for (op, expected) in special_formats {

        assert_eq!(

            op.to_string(),

            expected,

            "Display format inconsistent for {:?}",

            op

        );

    }



    // Verify snake_case format for most operations

    let snake_case_ops = vec![

        DsqpOperation::BulkInsert,

        DsqpOperation::BulkUpsert,

        DsqpOperation::DedupCheck,

        DsqpOperation::DedupFind,

        DsqpOperation::GraphAddEdge,

        DsqpOperation::GraphQueryEdge,

        DsqpOperation::GraphQueryDegree,

        DsqpOperation::GraphTopNodes,

        DsqpOperation::GraphMatch,

        DsqpOperation::GraphKhop,

        DsqpOperation::GraphShortestPath,

        DsqpOperation::GraphPageRank,

        DsqpOperation::AltIndexBuild,

        DsqpOperation::AltIndexLookup,

        DsqpOperation::AltIndexStats,

        DsqpOperation::CamalTune,

        DsqpOperation::CamalStatus,

        // v5.0: Spatial (R-Tree)

        DsqpOperation::SpatialSearch,

        DsqpOperation::SpatialKnn,

        DsqpOperation::SpatialBuildIndex,

        DsqpOperation::SpatialPersist,

    ];



    for op in snake_case_ops {

        let display = op.to_string();

        assert!(

            display.contains('_')

                || display

                    .chars()

                    .all(|c| c.is_lowercase() || c.is_ascii_digit()),

            "Display output should be snake_case: got '{}' for {:?}",

            display,

            op

        );

    }

}



// =========================================================================

// Stage 2: Proptest invariants (铁律 29)

// =========================================================================



#[test]

fn display_roundtrip_invariant() {

    // Test invariant: Display -> String -> Display should be consistent

    let operations = vec![

        DsqpOperation::Select,

        DsqpOperation::Insert,

        DsqpOperation::VectorSearch,

        DsqpOperation::Backup,

        DsqpOperation::Metrics,

    ];



    for op in operations {

        let display_str = op.to_string();

        assert!(!display_str.is_empty());



        // Verify the Display output is in all_operation_names

        let names = DsqpOperation::all_operation_names();

        assert!(names.contains(&display_str.as_str()));

    }

}



#[test]

fn serde_roundtrip_invariant() {

    // Test invariant: Serialize -> Deserialize should preserve equality

    let operations = vec![

        DsqpOperation::Select,

        DsqpOperation::Insert,

        DsqpOperation::VectorSearch,

        DsqpOperation::Backup,

        DsqpOperation::Metrics,

    ];



    for op in operations {

        let serialized = serde_json::to_string(&op).unwrap();

        let deserialized: DsqpOperation = serde_json::from_str(&serialized).unwrap();

        assert_eq!(

            op, deserialized,

            "Roundtrip serialization failed for {:?}",

            op

        );

    }

}



#[test]

fn clone_equality_invariant() {

    // Test invariant: Clone should produce equal operations

    let operations = vec![

        DsqpOperation::Select,

        DsqpOperation::Insert,

        DsqpOperation::VectorSearch,

    ];



    for op in operations {

        let cloned = op.clone();

        assert_eq!(op, cloned, "Clone should preserve equality");

    }

}

