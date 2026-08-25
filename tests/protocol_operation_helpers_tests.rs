/// 覆盖率驱动测试：src/protocol/operation_helpers.rs
///
/// 测试 DsqpOperation 的 FromStr 实现（字符串反向映射）：
/// - 66 个变体全部可正向解析
/// - snake_case 别名（vector_search → VectorSearch 等）
/// - 大小写不敏感（to_lowercase）
/// - 无效输入返回 Err
/// - 空字符串、空白字符串边界
use pks_db::protocol::DsqpOperation;
use std::str::FromStr;

// =========================================================================
// 全量变体正向解析 — 通过 all_operation_names 驱动覆盖所有 match 臂
// =========================================================================

/// 验证 FromStr 能解析 all_operation_names 返回的每一个名称
#[test]
fn from_str_parses_all_variant_names() {
    let names = DsqpOperation::all_operation_names();
    // 确保 names 非空且数量正确（74 个变体：截至 rtree spatial_persist /
    // 分布式批次操作等新增；数量变化时更新此数字）
    assert_eq!(
        names.len(),
        74,
        "all_operation_names 应返回 74 个名称，若数字变化需更新测试"
    );

    let mut parsed = 0usize;
    let mut failures = Vec::new();

    for name in &names {
        match DsqpOperation::from_str(name) {
            Ok(op) => {
                // 往返验证：Display 输出应与输入一致（小写形式）
                let display = op.to_string();
                assert_eq!(
                    display, *name,
                    "FromStr→Display 往返失败：'{name}' 解析后 Display 为 '{display}'"
                );
                parsed += 1;
            }
            Err(e) => {
                // name 为 &&str，直接解引用得到 &str，避免在双重引用上误用 clone
                failures.push((*name, e));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "FromStr 未能解析以下名称: {:?}",
        failures
    );
    assert_eq!(parsed, 74, "应成功解析全部 74 个变体，实际解析 {parsed}");
}

// =========================================================================
// snake_case 别名 — 验证下划线形式也能解析
// =========================================================================

#[test]
fn from_str_accepts_snake_case_alias_for_vectorsearch() {
    // vector_search（snake_case）应解析为 VectorSearch
    let op = DsqpOperation::from_str("vector_search")
        .expect("snake_case 别名 'vector_search' 应解析成功");
    assert_eq!(
        op,
        DsqpOperation::VectorSearch,
        "vector_search 应解析为 VectorSearch"
    );
}

#[test]
fn from_str_accepts_snake_case_alias_for_textsearch() {
    let op =
        DsqpOperation::from_str("text_search").expect("snake_case 别名 'text_search' 应解析成功");
    assert_eq!(
        op,
        DsqpOperation::TextSearch,
        "text_search 应解析为 TextSearch"
    );
}

#[test]
fn from_str_accepts_snake_case_alias_for_hybridsearch() {
    let op = DsqpOperation::from_str("hybrid_search")
        .expect("snake_case 别名 'hybrid_search' 应解析成功");
    assert_eq!(
        op,
        DsqpOperation::HybridSearch,
        "hybrid_search 应解析为 HybridSearch"
    );
}

// =========================================================================
// 大小写不敏感 — to_lowercase 行为
// =========================================================================

#[test]
fn from_str_is_case_insensitive_uppercase() {
    let op = DsqpOperation::from_str("SELECT").expect("大写 SELECT 应解析成功");
    assert_eq!(op, DsqpOperation::Select, "大写 SELECT 应解析为 Select");
}

#[test]
fn from_str_is_case_insensitive_mixed_case() {
    let op = DsqpOperation::from_str("VeCtOrSeArCh").expect("混合大小写应解析成功");
    assert_eq!(
        op,
        DsqpOperation::VectorSearch,
        "混合大小写应解析为 VectorSearch"
    );
}

#[test]
fn from_str_is_case_insensitive_with_snake_alias() {
    let op = DsqpOperation::from_str("HYBRID_SEARCH").expect("大写 snake_case 应解析成功");
    assert_eq!(
        op,
        DsqpOperation::HybridSearch,
        "大写 HYBRID_SEARCH 应解析为 HybridSearch"
    );
}

// =========================================================================
// 错误路径
// =========================================================================

/// 完全未知的操作名应返回 Err
#[test]
fn from_str_unknown_operation_returns_err() {
    let result = DsqpOperation::from_str("nonexistent_operation_xyz");
    assert!(result.is_err(), "未知操作名应返回 Err");
}

/// 错误消息包含原始输入（大小写保持）
#[test]
fn from_str_error_message_contains_original_input() {
    let result = DsqpOperation::from_str("BadOp!");
    let err = result.expect_err("应返回 Err");
    assert!(
        err.contains("BadOp!"),
        "错误消息应包含原始输入 'BadOp!'，实际: {err}"
    );
    assert!(
        err.contains("unknown operation") || err.contains("typo"),
        "错误消息应包含未知操作提示，实际: {err}"
    );
}

/// 空字符串应返回 Err（不匹配任何变体）
#[test]
fn from_str_empty_string_returns_err() {
    let result = DsqpOperation::from_str("");
    assert!(result.is_err(), "空字符串应返回 Err");
}

/// 仅空白字符串应返回 Err
#[test]
fn from_str_whitespace_only_returns_err() {
    let result = DsqpOperation::from_str("   ");
    assert!(result.is_err(), "仅空白字符串应返回 Err");
}

/// 含前导/尾部空格的合法操作名应解析失败
#[test]
fn from_str_leading_whitespace_returns_err() {
    let result = DsqpOperation::from_str(" select");
    assert!(result.is_err(), "前导空格导致不匹配，应返回 Err");
}

/// 解析成功后 Display 往返验证：大写输入 → 小写 Display
#[test]
fn from_str_uppercase_input_displays_as_lowercase() {
    let op = DsqpOperation::from_str("INSERT").expect("应解析成功");
    let display = op.to_string();
    assert_eq!(
        display, "insert",
        "大写 INSERT 的 Display 应为小写 'insert'"
    );
}

// =========================================================================
// 代表性变体抽样 — 确保各分类核心操作均可解析
// =========================================================================

/// CRUD 核心操作
#[test]
fn from_str_parses_crud_variants() {
    assert_eq!(
        DsqpOperation::from_str("select").unwrap(),
        DsqpOperation::Select
    );
    assert_eq!(
        DsqpOperation::from_str("insert").unwrap(),
        DsqpOperation::Insert
    );
    assert_eq!(
        DsqpOperation::from_str("upsert").unwrap(),
        DsqpOperation::Upsert
    );
    assert_eq!(
        DsqpOperation::from_str("update").unwrap(),
        DsqpOperation::Update
    );
    assert_eq!(
        DsqpOperation::from_str("delete").unwrap(),
        DsqpOperation::Delete
    );
    assert_eq!(
        DsqpOperation::from_str("aggregate").unwrap(),
        DsqpOperation::Aggregate
    );
}

/// 事务与工作流操作
#[test]
fn from_str_parses_transaction_variants() {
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
    assert_eq!(
        DsqpOperation::from_str("pipeline").unwrap(),
        DsqpOperation::Pipeline
    );
    assert_eq!(
        DsqpOperation::from_str("call").unwrap(),
        DsqpOperation::Call
    );
}

/// 图操作
#[test]
fn from_str_parses_graph_variants() {
    assert_eq!(
        DsqpOperation::from_str("graph_add_edge").unwrap(),
        DsqpOperation::GraphAddEdge
    );
    assert_eq!(
        DsqpOperation::from_str("graph_query_edge").unwrap(),
        DsqpOperation::GraphQueryEdge
    );
    assert_eq!(
        DsqpOperation::from_str("graph_query_degree").unwrap(),
        DsqpOperation::GraphQueryDegree
    );
    assert_eq!(
        DsqpOperation::from_str("graph_top_nodes").unwrap(),
        DsqpOperation::GraphTopNodes
    );
}

/// 知识图谱操作
#[test]
fn from_str_parses_kg_variants() {
    assert_eq!(
        DsqpOperation::from_str("kg_add_triple").unwrap(),
        DsqpOperation::KgAddTriple
    );
    assert_eq!(
        DsqpOperation::from_str("kg_query").unwrap(),
        DsqpOperation::KgQuery
    );
    assert_eq!(
        DsqpOperation::from_str("kg_path_query").unwrap(),
        DsqpOperation::KgPathQuery
    );
    assert_eq!(
        DsqpOperation::from_str("kg_transitive_closure").unwrap(),
        DsqpOperation::KgTransitiveClosure
    );
    assert_eq!(
        DsqpOperation::from_str("kg_forward_reason").unwrap(),
        DsqpOperation::KgForwardReason
    );
    assert_eq!(
        DsqpOperation::from_str("kg_stats").unwrap(),
        DsqpOperation::KgStats
    );
}

/// 列存引擎操作
#[test]
fn from_str_parses_columnar_variants() {
    assert_eq!(
        DsqpOperation::from_str("columnar_create").unwrap(),
        DsqpOperation::ColumnarCreate
    );
    assert_eq!(
        DsqpOperation::from_str("columnar_insert").unwrap(),
        DsqpOperation::ColumnarInsert
    );
    assert_eq!(
        DsqpOperation::from_str("columnar_scan").unwrap(),
        DsqpOperation::ColumnarScan
    );
    assert_eq!(
        DsqpOperation::from_str("columnar_aggregate").unwrap(),
        DsqpOperation::ColumnarAggregate
    );
    assert_eq!(
        DsqpOperation::from_str("columnar_filter").unwrap(),
        DsqpOperation::ColumnarFilter
    );
}

/// v3.8 / 论文优化操作
#[test]
fn from_str_parses_v38_variants() {
    assert_eq!(
        DsqpOperation::from_str("batch_vector_search").unwrap(),
        DsqpOperation::BatchVectorSearch
    );
    assert_eq!(
        DsqpOperation::from_str("vector_merge").unwrap(),
        DsqpOperation::VectorMerge
    );
    assert_eq!(
        DsqpOperation::from_str("vector_stats").unwrap(),
        DsqpOperation::VectorStats
    );
    assert_eq!(
        DsqpOperation::from_str("create_view").unwrap(),
        DsqpOperation::CreateView
    );
    assert_eq!(
        DsqpOperation::from_str("drop_view").unwrap(),
        DsqpOperation::DropView
    );
    assert_eq!(
        DsqpOperation::from_str("query_view").unwrap(),
        DsqpOperation::QueryView
    );
    assert_eq!(
        DsqpOperation::from_str("drop_table").unwrap(),
        DsqpOperation::DropTable
    );
    assert_eq!(
        DsqpOperation::from_str("metrics").unwrap(),
        DsqpOperation::Metrics
    );
}

/// Auto-Embed + GraphRAG + DiskANN + 备份
#[test]
fn from_str_parses_embed_graphrag_variants() {
    assert_eq!(
        DsqpOperation::from_str("auto_embed_config").unwrap(),
        DsqpOperation::AutoEmbedConfig
    );
    assert_eq!(
        DsqpOperation::from_str("auto_embed_status").unwrap(),
        DsqpOperation::AutoEmbedStatus
    );
    assert_eq!(
        DsqpOperation::from_str("graph_rag_insert").unwrap(),
        DsqpOperation::GraphRagInsert
    );
    assert_eq!(
        DsqpOperation::from_str("graph_rag_search").unwrap(),
        DsqpOperation::GraphRagSearch
    );
    assert_eq!(
        DsqpOperation::from_str("graph_rag_communities").unwrap(),
        DsqpOperation::GraphRagCommunities
    );
    assert_eq!(
        DsqpOperation::from_str("graph_rag_batch_search").unwrap(),
        DsqpOperation::GraphRagBatchSearch
    );
    assert_eq!(
        DsqpOperation::from_str("diskann_search").unwrap(),
        DsqpOperation::DiskAnnSearch
    );
    assert_eq!(
        DsqpOperation::from_str("backup").unwrap(),
        DsqpOperation::Backup
    );
    assert_eq!(
        DsqpOperation::from_str("restore").unwrap(),
        DsqpOperation::Restore
    );
}

/// 索引维护 + 去重 + Agent Memory
#[test]
fn from_str_parses_index_dedup_memory_variants() {
    assert_eq!(
        DsqpOperation::from_str("vector_compact").unwrap(),
        DsqpOperation::VectorCompact
    );
    assert_eq!(
        DsqpOperation::from_str("vector_range_search").unwrap(),
        DsqpOperation::VectorRangeSearch
    );
    assert_eq!(
        DsqpOperation::from_str("dedup_vector").unwrap(),
        DsqpOperation::DedupVector
    );
    assert_eq!(
        DsqpOperation::from_str("dedup_check").unwrap(),
        DsqpOperation::DedupCheck
    );
    assert_eq!(
        DsqpOperation::from_str("dedup_find").unwrap(),
        DsqpOperation::DedupFind
    );
    assert_eq!(
        DsqpOperation::from_str("observe").unwrap(),
        DsqpOperation::Observe
    );
    assert_eq!(
        DsqpOperation::from_str("actuate").unwrap(),
        DsqpOperation::Actuate
    );
    assert_eq!(
        DsqpOperation::from_str("subscribe").unwrap(),
        DsqpOperation::Subscribe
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

/// ALT-Index + CAMAL
#[test]
fn from_str_parses_altindex_camal_variants() {
    assert_eq!(
        DsqpOperation::from_str("alt_index_build").unwrap(),
        DsqpOperation::AltIndexBuild
    );
    assert_eq!(
        DsqpOperation::from_str("alt_index_lookup").unwrap(),
        DsqpOperation::AltIndexLookup
    );
    assert_eq!(
        DsqpOperation::from_str("alt_index_stats").unwrap(),
        DsqpOperation::AltIndexStats
    );
    assert_eq!(
        DsqpOperation::from_str("camal_tune").unwrap(),
        DsqpOperation::CamalTune
    );
    assert_eq!(
        DsqpOperation::from_str("camal_status").unwrap(),
        DsqpOperation::CamalStatus
    );
}
