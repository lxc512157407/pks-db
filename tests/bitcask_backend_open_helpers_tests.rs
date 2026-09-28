//! bitcask_backend/open.rs 辅助方法直接覆盖测试（互补文件）
//!
//! 与 bitcask_backend_open_coverage_tests.rs 互补：后者经 StorageBackend trait
//! 间接覆盖构造路径；本文件直接调用 #[doc(hidden)] pub 辅助方法，精确覆盖：
//! - is_schema_registered（未注册/空 fields/非空 fields 三分支）
//! - serialize_row_for_table（有 schema 紧凑 vs 无 schema 自描述）
//! - entity_graph_arc（注入后读回 + 多次注入覆盖）
//! - ensure_namespace（无 entity/幂等/I64 主键 direct_index）
//!
//! 设计原则（铁律 17）：AAA 三段式 + 精确断言 + 独立 fixture。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, Row, SmallStr};
use std::sync::Arc;

// ── 辅助构造 ────────────────────────────────────────────────────────────

/// 构造带 I64 主键 + 一个可选索引字段的 EntityDef。
fn make_entity(table: &str, indexed: bool) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "status".to_string(),
                field_type: FieldType::String,
                indexed,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 构造 fields 为空的 EntityDef。
fn make_empty_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        cluster_by: None,
        fields: vec![],
        ..Default::default()
    }
}

/// 构造一行 Row（使用 SmallStr::new 安全构造）。
fn make_row(key: i64, values: &[CompactValue]) -> Row {
    Row {
        key,
        field_names: Arc::new(vec!["id".to_string(), "status".to_string()]),
        values: values.iter().cloned().collect(),
     system_values: std::collections::HashMap::new()}
}

/// 注入单表 entity_graph 的快捷函数。
fn backend_with_table(table: &str, indexed: bool) -> BitcaskBackend {
    let backend = BitcaskBackend::open_memory().expect("open_memory 失败");
    let graph = Arc::new(dashmap::DashMap::new());
    graph.insert(table.to_string(), make_entity(table, indexed));
    backend.with_entity_graph(graph)
}

// ====================================================================
// is_schema_registered — 三分支
// ====================================================================

/// 未注册表 → false。
#[test]
fn is_schema_registered_false_for_unregistered() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 失败");
    assert!(
        !backend.is_schema_registered("nonexistent"),
        "未注册表应返回 false"
    );
}

/// 注册了但 fields 为空 → false（空 schema 不算已注册）。
#[test]
fn is_schema_registered_false_for_empty_fields() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 失败");
    let graph = Arc::new(dashmap::DashMap::new());
    graph.insert("empty".to_string(), make_empty_entity("empty"));
    let backend = backend.with_entity_graph(graph);

    assert!(
        !backend.is_schema_registered("empty"),
        "fields 为空应返回 false"
    );
}

/// 注册且 fields 非空 → true。
#[test]
fn is_schema_registered_true_for_populated_fields() {
    let backend = backend_with_table("real", false);
    assert!(
        backend.is_schema_registered("real"),
        "fields 非空应返回 true"
    );
}

// ====================================================================
// entity_graph_arc — 注入与读回
// ====================================================================

/// with_entity_graph 注入后 entity_graph_arc 能读回。
#[test]
fn entity_graph_arc_reads_injected_graph() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 失败");
    let graph = Arc::new(dashmap::DashMap::new());
    graph.insert("users".to_string(), make_entity("users", false));

    let injected = backend.with_entity_graph(Arc::clone(&graph));
    let recovered = injected.entity_graph_arc();

    assert_eq!(recovered.len(), 1);
    assert!(recovered.get("users").is_some());
}

/// 多次 with_entity_graph 以最后一次为准。
#[test]
fn entity_graph_arc_second_injection_overwrites_first() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 失败");
    let g1 = Arc::new(dashmap::DashMap::new());
    g1.insert("first".to_string(), make_entity("first", false));
    let g2 = Arc::new(dashmap::DashMap::new());
    g2.insert("second".to_string(), make_entity("second", false));

    let stage2 = backend.with_entity_graph(g1).with_entity_graph(g2);
    let graph = stage2.entity_graph_arc();

    assert!(graph.get("second").is_some(), "应以第二次注入为准");
    assert!(!graph.get("first").is_some(), "第一次应被覆盖");
}

// ====================================================================
// serialize_row_for_table — 格式选择
// ====================================================================

/// 有 schema → 紧凑格式（输出非空且较短）。
#[test]
fn serialize_row_for_table_with_schema_produces_compact_output() {
    let backend = backend_with_table("schema_tbl", false);
    let row = make_row(
        1,
        &[
            CompactValue::I64(1),
            CompactValue::SmallStr(SmallStr::new("ok").unwrap()),
        ],
    );

    let bytes = backend.serialize_row_for_table(&row, "schema_tbl");

    assert!(!bytes.is_empty(), "有 schema 序列化输出应非空");
    // 紧凑格式不含字段名（由 schema 消除），应比自描述格式短
    let no_schema_bytes = BitcaskBackend::open_memory()
        .unwrap()
        .serialize_row_for_table(&row, "x");
    assert!(
        bytes.len() < no_schema_bytes.len(),
        "紧凑格式（{}字节）应短于自描述格式（{}字节）",
        bytes.len(),
        no_schema_bytes.len()
    );
}

/// 无 schema → 自描述格式（输出非空且含字段名）。
#[test]
fn serialize_row_for_table_without_schema_produces_self_describing_output() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 失败");
    let row = make_row(
        2,
        &[
            CompactValue::I64(2),
            CompactValue::SmallStr(SmallStr::new("no").unwrap()),
        ],
    );

    let bytes = backend.serialize_row_for_table(&row, "unknown");

    assert!(!bytes.is_empty(), "无 schema 序列化输出应非空");
    // 自描述格式包含字段名 "id" 和 "status"，输出中应含这些字节
    let contains_id = bytes.windows(2).any(|w| w == b"id");
    assert!(contains_id, "自描述格式应包含字段名 'id' 的字节");
}

/// 有 schema 与无 schema 输出不同。
#[test]
fn serialize_row_for_table_schema_awareness_diverges() {
    let with_schema = backend_with_table("s", false);
    let no_schema = BitcaskBackend::open_memory().expect("open_memory 失败");
    let row = make_row(
        9,
        &[
            CompactValue::I64(9),
            CompactValue::SmallStr(SmallStr::new("x").unwrap()),
        ],
    );

    let a = with_schema.serialize_row_for_table(&row, "s");
    let b = no_schema.serialize_row_for_table(&row, "s");

    assert_ne!(a, b, "有/无 schema 的序列化输出应不同");
}

// ====================================================================
// ensure_namespace — 分支覆盖
// ====================================================================

/// 无 entity 注册时也能创建 namespace（indexed 为空走 create_namespace）。
#[test]
fn ensure_namespace_without_entity_creates_plain_namespace() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 失败");

    backend
        .ensure_namespace("no_entity")
        .expect("ensure_namespace 应成功");

    assert!(backend.engine.namespace_id("no_entity").is_ok());
}

/// 有 entity 但无索引字段 → create_namespace（普通）。
#[test]
fn ensure_namespace_unindexed_table_creates_plain_namespace() {
    let backend = backend_with_table("plain", false);

    backend
        .ensure_namespace("plain")
        .expect("ensure_namespace 应成功");

    assert!(backend.engine.namespace_id("plain").is_ok());
}

/// 有 entity 且有索引字段 → create_namespace_with_index。
#[test]
fn ensure_namespace_indexed_table_creates_indexed_namespace() {
    let backend = backend_with_table("indexed", true);

    backend
        .ensure_namespace("indexed")
        .expect("ensure_namespace 应成功");

    assert!(backend.engine.namespace_id("indexed").is_ok());
}

/// 幂等：重复调用不报错。
#[test]
fn ensure_namespace_idempotent() {
    let backend = BitcaskBackend::open_memory().expect("open_memory 失败");

    backend.ensure_namespace("idem").expect("第一次");
    backend.ensure_namespace("idem").expect("第二次幂等");

    assert!(backend.engine.namespace_id("idem").is_ok());
}

/// I64 主键表触发 enable_direct_index（不报错）。
#[test]
fn ensure_namespace_i64_primary_key_triggers_direct_index() {
    let backend = backend_with_table("i64pk", false);

    backend
        .ensure_namespace("i64pk")
        .expect("I64 主键表 ensure_namespace 应成功");

    assert!(backend.engine.namespace_id("i64pk").is_ok());
}

// ====================================================================
// 组合：磁盘后端端到端
// ====================================================================

/// 磁盘后端注入 schema + ensure_namespace + serialize 完整流程。
#[test]
fn disk_backend_full_flow_schema_namespace_serialize() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_file = tmp.path().join("e2e_backend.pks");

    let backend = BitcaskBackend::open_path(&db_file).expect("open_path 失败");
    let graph = Arc::new(dashmap::DashMap::new());
    graph.insert("e2e".to_string(), make_entity("e2e", true));
    let backend = backend.with_entity_graph(graph);

    backend
        .ensure_namespace("e2e")
        .expect("ensure_namespace 失败");
    let row = make_row(
        42,
        &[
            CompactValue::I64(42),
            CompactValue::SmallStr(SmallStr::new("e2e").unwrap()),
        ],
    );
    let bytes = backend.serialize_row_for_table(&row, "e2e");

    assert!(backend.is_schema_registered("e2e"));
    assert!(backend.engine.namespace_id("e2e").is_ok());
    assert!(!bytes.is_empty(), "序列化输出应非空");
}
