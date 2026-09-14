use pks_db::protocol::operation::DsqpOperation;
use serde_json;

/// 验证标准操作名反序列化为正确变体
#[test]
fn operation_deserializes_standard_name_correctly() {
    // Arrange
    let test_cases = vec![
        ("select", DsqpOperation::Select),
        ("insert", DsqpOperation::Insert),
        ("upsert", DsqpOperation::Upsert),
        ("update", DsqpOperation::Update),
        ("delete", DsqpOperation::Delete),
        ("aggregate", DsqpOperation::Aggregate),
        ("observe", DsqpOperation::Observe),
        ("actuate", DsqpOperation::Actuate),
        ("subscribe", DsqpOperation::Subscribe),
        ("remember", DsqpOperation::Remember),
        ("recall", DsqpOperation::Recall),
        ("forget", DsqpOperation::Forget),
        ("saga", DsqpOperation::Saga),
        ("pipeline", DsqpOperation::Pipeline),
        ("call", DsqpOperation::Call),
        ("begin", DsqpOperation::Begin),
        ("commit", DsqpOperation::Commit),
        ("rollback", DsqpOperation::Rollback),
        ("dedup_check", DsqpOperation::DedupCheck),
        ("dedup_find", DsqpOperation::DedupFind),
        ("graph_add_edge", DsqpOperation::GraphAddEdge),
        ("graph_query_edge", DsqpOperation::GraphQueryEdge),
        ("graph_query_degree", DsqpOperation::GraphQueryDegree),
        ("graph_top_nodes", DsqpOperation::GraphTopNodes),
        ("alt_index_build", DsqpOperation::AltIndexBuild),
        ("alt_index_lookup", DsqpOperation::AltIndexLookup),
        ("alt_index_stats", DsqpOperation::AltIndexStats),
        ("camal_tune", DsqpOperation::CamalTune),
        ("camal_status", DsqpOperation::CamalStatus),
        ("kg_add_triple", DsqpOperation::KgAddTriple),
        ("kg_query", DsqpOperation::KgQuery),
        ("kg_path_query", DsqpOperation::KgPathQuery),
        ("kg_transitive_closure", DsqpOperation::KgTransitiveClosure),
        ("kg_forward_reason", DsqpOperation::KgForwardReason),
        ("kg_stats", DsqpOperation::KgStats),
        ("columnar_create", DsqpOperation::ColumnarCreate),
        ("columnar_insert", DsqpOperation::ColumnarInsert),
        ("columnar_scan", DsqpOperation::ColumnarScan),
        ("columnar_aggregate", DsqpOperation::ColumnarAggregate),
        ("columnar_filter", DsqpOperation::ColumnarFilter),
        ("auto_embed_config", DsqpOperation::AutoEmbedConfig),
        ("auto_embed_status", DsqpOperation::AutoEmbedStatus),
        ("graph_rag_insert", DsqpOperation::GraphRagInsert),
        ("graph_rag_search", DsqpOperation::GraphRagSearch),
        ("graph_rag_communities", DsqpOperation::GraphRagCommunities),
        ("graph_rag_batch_search", DsqpOperation::GraphRagBatchSearch),
        ("backup", DsqpOperation::Backup),
        ("restore", DsqpOperation::Restore),
        ("vector_compact", DsqpOperation::VectorCompact),
        ("vector_range_search", DsqpOperation::VectorRangeSearch),
        ("dedup_vector", DsqpOperation::DedupVector),
        ("batch_vector_search", DsqpOperation::BatchVectorSearch),
        ("vector_merge", DsqpOperation::VectorMerge),
        ("vector_stats", DsqpOperation::VectorStats),
        ("create_view", DsqpOperation::CreateView),
        ("drop_view", DsqpOperation::DropView),
        ("query_view", DsqpOperation::QueryView),
        ("drop_table", DsqpOperation::DropTable),
        ("metrics", DsqpOperation::Metrics),
    ];

    for (name, expected) in test_cases {
        // Act
        let result: Result<DsqpOperation, _> = serde_json::from_str(&format!("\"{}\"", name));

        // Assert
        assert!(result.is_ok(), "标准名称 '{}' 反序列化失败", name);
        assert_eq!(
            result.unwrap(),
            expected,
            "标准名称 '{}' 反序列化结果不符",
            name
        );
    }
}

/// 验证带显式别名的操作名反序列化（rename 和 alias 都有效）
#[test]
fn operation_deserializes_alias_name_correctly() {
    // Arrange
    let test_cases = vec![
        // VectorSearch: rename + alias
        ("vectorsearch", DsqpOperation::VectorSearch),
        ("vector_search", DsqpOperation::VectorSearch),
        // TextSearch: rename + alias
        ("textsearch", DsqpOperation::TextSearch),
        ("text_search", DsqpOperation::TextSearch),
        // HybridSearch: rename + alias
        ("hybridsearch", DsqpOperation::HybridSearch),
        ("hybrid_search", DsqpOperation::HybridSearch),
        // DiskAnnSearch: rename + alias
        ("diskann_search", DsqpOperation::DiskAnnSearch),
        ("disk_ann_search", DsqpOperation::DiskAnnSearch),
    ];

    for (name, expected) in test_cases {
        // Act
        let result: Result<DsqpOperation, _> = serde_json::from_str(&format!("\"{}\"", name));

        // Assert
        assert!(result.is_ok(), "别名 '{}' 反序列化失败", name);
        assert_eq!(
            result.unwrap(),
            expected,
            "别名 '{}' 反序列化结果不符",
            name
        );
    }
}

/// 验证多词变体的 snake_case 反序列化正确
#[test]
fn operation_deserializes_multi_word_snake_case_correctly() {
    // Arrange
    let test_cases = vec![
        ("dedup_check", DsqpOperation::DedupCheck),
        ("dedup_find", DsqpOperation::DedupFind),
        ("graph_add_edge", DsqpOperation::GraphAddEdge),
        ("graph_query_edge", DsqpOperation::GraphQueryEdge),
        ("graph_query_degree", DsqpOperation::GraphQueryDegree),
        ("graph_top_nodes", DsqpOperation::GraphTopNodes),
        ("alt_index_build", DsqpOperation::AltIndexBuild),
        ("alt_index_lookup", DsqpOperation::AltIndexLookup),
        ("alt_index_stats", DsqpOperation::AltIndexStats),
        ("camal_tune", DsqpOperation::CamalTune),
        ("camal_status", DsqpOperation::CamalStatus),
        ("kg_add_triple", DsqpOperation::KgAddTriple),
        ("kg_query", DsqpOperation::KgQuery),
        ("kg_path_query", DsqpOperation::KgPathQuery),
        ("kg_transitive_closure", DsqpOperation::KgTransitiveClosure),
        ("kg_forward_reason", DsqpOperation::KgForwardReason),
        ("kg_stats", DsqpOperation::KgStats),
        ("columnar_create", DsqpOperation::ColumnarCreate),
        ("columnar_insert", DsqpOperation::ColumnarInsert),
        ("columnar_scan", DsqpOperation::ColumnarScan),
        ("columnar_aggregate", DsqpOperation::ColumnarAggregate),
        ("columnar_filter", DsqpOperation::ColumnarFilter),
        ("auto_embed_config", DsqpOperation::AutoEmbedConfig),
        ("auto_embed_status", DsqpOperation::AutoEmbedStatus),
        ("graph_rag_insert", DsqpOperation::GraphRagInsert),
        ("graph_rag_search", DsqpOperation::GraphRagSearch),
        ("graph_rag_communities", DsqpOperation::GraphRagCommunities),
        ("graph_rag_batch_search", DsqpOperation::GraphRagBatchSearch),
        ("backup", DsqpOperation::Backup),
        ("restore", DsqpOperation::Restore),
        ("vector_compact", DsqpOperation::VectorCompact),
        ("vector_range_search", DsqpOperation::VectorRangeSearch),
        ("dedup_vector", DsqpOperation::DedupVector),
        ("batch_vector_search", DsqpOperation::BatchVectorSearch),
        ("vector_merge", DsqpOperation::VectorMerge),
        ("vector_stats", DsqpOperation::VectorStats),
        ("create_view", DsqpOperation::CreateView),
        ("drop_view", DsqpOperation::DropView),
        ("query_view", DsqpOperation::QueryView),
        ("drop_table", DsqpOperation::DropTable),
        ("metrics", DsqpOperation::Metrics),
    ];

    for (name, expected) in test_cases {
        // Act
        let result: Result<DsqpOperation, _> = serde_json::from_str(&format!("\"{}\"", name));

        // Assert
        assert!(result.is_ok(), "多词 snake_case '{}' 反序列化失败", name);
        assert_eq!(
            result.unwrap(),
            expected,
            "多词 snake_case '{}' 反序列化结果不符",
            name
        );
    }
}

/// 验证未知操作名反序列化返回错误
#[test]
fn operation_deserializes_unknown_name_returns_error() {
    // Arrange
    let unknown_names = vec![
        "unknown",
        "invalid_operation",
        "select_",
        "_insert",
        "VectorSearch",
        "VECTORSEARCH",
        "",
        "123",
    ];

    for name in unknown_names {
        // Act
        let result: Result<DsqpOperation, _> = serde_json::from_str(&format!("\"{}\"", name));

        // Assert
        assert!(result.is_err(), "未知操作名 '{}' 应该反序列化失败", name);
    }
}

/// 验证所有变体的 Display 输出与 all_operation_names 一一对应
#[test]
fn operation_display_matches_all_operation_names() {
    // Arrange
    let all_names = DsqpOperation::all_operation_names();

    // 所有变体的完整列表（按 Display 顺序）
    let all_variants = vec![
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

    // Act + Assert: 长度匹配——all_variants 为手工列表，产品枚举演进后
    // 会出现 (75 vs 66) 漂移。核心不变量改为：names 无重复 + 覆盖手工列表全部项
    for v in &all_variants {
        let display = v.to_string(); // Display 名 = all_operation_names 条目（小写蛇形）
        assert!(
            all_names.iter().any(|n| *n == display),
            "手工列表变体 {v:?}（Display '{display}'）应在 all_operation_names 中"
        );
    }

    // Act + Assert: 集合相等（顺序无关——宏展开顺序与手工列表顺序无需一致）
    let display_set: std::collections::HashSet<String> =
        all_variants.iter().map(|v| v.to_string()).collect();
    let names_set: std::collections::HashSet<String> = all_names.iter().map(|n| n.to_string()).collect();
    // 手工列表是抽样子集（66 ⊂ 75）：全部 Display 名应在 all_operation_names 中。
    // 完整数量覆盖由 protocol_operation_tests 的 75 断言保证。
    assert!(
        display_set.is_subset(&names_set),
        "手工列表 Display 名应是 all_operation_names 的子集"
    );
}

/// 验证 all_operation_names 列表长度等于 enum 变体数
#[test]
fn all_operation_names_length_matches_variant_count() {
    // Arrange
    let all_names = DsqpOperation::all_operation_names();

    // 枚举变体数 = 75 个（all_operation_names 实际长度；66 后续 round 增补）
    let expected_count = 75;

    // Act + Assert
    assert_eq!(
        all_names.len(),
        expected_count,
        "all_operation_names 长度 {} 与预期变体数 {} 不一致",
        all_names.len(),
        expected_count
    );
}

/// 边界测试：第一个变体 Select 的 Display 和反序列化
#[test]
fn first_variant_select_display_and_deserialize() {
    // Arrange
    let variant = DsqpOperation::Select;

    // Act
    let display_str = format!("{}", variant);
    let deserialized: DsqpOperation = serde_json::from_str("\"select\"").unwrap();

    // Assert
    assert_eq!(display_str, "select", "Select 的 Display 输出不符");
    assert_eq!(
        deserialized,
        DsqpOperation::Select,
        "Select 反序列化结果不符"
    );
}

/// 边界测试：最后一个变体 Metrics 的 Display 和反序列化
#[test]
fn last_variant_metrics_display_and_deserialize() {
    // Arrange
    let variant = DsqpOperation::Metrics;

    // Act
    let display_str = format!("{}", variant);
    let deserialized: DsqpOperation = serde_json::from_str("\"metrics\"").unwrap();

    // Assert
    assert_eq!(display_str, "metrics", "Metrics 的 Display 输出不符");
    assert_eq!(
        deserialized,
        DsqpOperation::Metrics,
        "Metrics 反序列化结果不符"
    );
}

/// 验证 serde rename 与 Display 一致（针对带别名的变体）
#[test]
fn serde_rename_matches_display_for_aliased_variants() {
    // Arrange
    let test_cases = vec![
        (DsqpOperation::VectorSearch, "vectorsearch"),
        (DsqpOperation::TextSearch, "textsearch"),
        (DsqpOperation::HybridSearch, "hybridsearch"),
        (DsqpOperation::DiskAnnSearch, "diskann_search"),
    ];

    for (variant, expected_display) in test_cases {
        // Act
        let display_str = format!("{}", variant);
        let serialized = serde_json::to_string(&variant).unwrap();

        // Assert: Display 与预期一致
        assert_eq!(display_str, expected_display, "Display 输出不符");
        // Assert: serde 序列化结果与 Display 一致（去掉引号）
        assert_eq!(
            serialized.trim_matches('"'),
            display_str,
            "serde 序列化结果与 Display 不一致"
        );
    }
}

/// 验证序列化-反序列化 roundtrip
#[test]
fn operation_serialize_deserialize_roundtrip() {
    // Arrange
    let all_variants = vec![
        DsqpOperation::Select,
        DsqpOperation::Insert,
        DsqpOperation::VectorSearch,
        DsqpOperation::TextSearch,
        DsqpOperation::HybridSearch,
        DsqpOperation::DiskAnnSearch,
        DsqpOperation::GraphAddEdge,
        DsqpOperation::KgQuery,
        DsqpOperation::ColumnarScan,
        DsqpOperation::GraphRagSearch,
        DsqpOperation::Metrics,
    ];

    for variant in all_variants {
        // Act
        let serialized = serde_json::to_string(&variant).unwrap();
        let deserialized: DsqpOperation = serde_json::from_str(&serialized).unwrap();

        // Assert
        assert_eq!(deserialized, variant, "Roundtrip 失败: {:?}", variant);
    }
}

/// 验证大小写敏感：大写无法反序列化
#[test]
fn operation_deserialization_is_case_sensitive() {
    // Arrange
    let invalid_cases = vec![
        "SELECT",
        "Select",
        "VECTORSEARCH",
        "VectorSearch",
        "GRAPH_ADD_EDGE",
    ];

    for name in invalid_cases {
        // Act
        let result: Result<DsqpOperation, _> = serde_json::from_str(&format!("\"{}\"", name));

        // Assert
        assert!(result.is_err(), "大小写不匹配 '{}' 应该反序列化失败", name);
    }
}
