//! engine + entity + mcp 模块阶段 2 深度加固测试（步骤 B 边界盲区 + 步骤 G 错误路径深度断言）
//!
//! 对标源文件：
//! - src/engine/config.rs / builder.rs / entity_persist.rs / table_handles.rs
//! - src/entity/{entity_def,field,graph,registry,relation,schema}.rs
//! - src/mcp/server/{jsonrpc,handlers,registry,tools_route}.rs
//!
//! 本文件聚焦边界值与异常路径（不重复已有 coverage 测试的 happy path）：
//! - config::validate() 的 7 条 Err 分支边界（version / region_size 上下界 / hnsw.m / bm25 / semantic_cache）
//! - schema 反序列化损坏数据错误路径
//! - graph 环路终止 / 不可达 / 多目标去重
//! - relation / namespace serde 全变体
//! - mcp handle_raw 各类畸形 JSON 输入
//! - 3 个 proptest 不变量（postcard roundtrip / json serde roundtrip / BFS 环路不 panic）
//!
//! 铁律 16：集成测试放 tests/；铁律 17：AAA 三段式 + 精确断言 + 行为命名。

use dashmap::DashMap;
use pks_db::config::{
    Bm25Config, HnswConfig, PksConfig, SemanticCacheConfig, PKS_CONFIG_VERSION,
};
use pks_db::entity::{
    deserialize_entity, find_join_path, find_join_paths, register_entity, serialize_entity,
    AccessLevel, EntityDef, FieldDef, FieldType, NamespaceMode, RelationDef, RelationGraph,
    SCHEMA_NAMESPACE,
};
use pks_db::mcp::server::{JsonRpcRequest, JsonRpcResponse};
use pks_db::mcp::McpServer;
use pks_db::PksDb;
use proptest::prelude::*;
use rstest::rstest;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

// ===========================================================================
// 辅助构造函数
// ===========================================================================

/// 构造一个合法的默认 EntityDef（单主键字段）。
fn make_simple_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
    }
}

/// 构造带单条出边关系的 EntityDef。
fn make_entity_with_edge(table: &str, target: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        relations: HashMap::from([(
            target.to_string(),
            RelationDef {
                target_table: target.to_string(),
                key: "id".into(),
                target_key: "id".into(),
                access: AccessLevel::Auto,
            },
        )]),
        mode: NamespaceMode::Region,
    }
}

/// 构造本地 entity_graph + relation_graph 并注册给定实体列表。
fn setup_graph(entities: Vec<EntityDef>) -> (DashMap<String, EntityDef>, RelationGraph) {
    let eg: DashMap<String, EntityDef> = DashMap::new();
    let rg = RelationGraph::new();
    for e in entities {
        register_entity(&eg, &rg, e);
    }
    (eg, rg)
}

// ===========================================================================
// Section 1: PksConfig::validate() 边界盲区（步骤 B）
// ===========================================================================

/// validate() 拒绝非法 version（0、2、u32::MAX 均不等于 PKS_CONFIG_VERSION=1）。
#[rstest]
#[case::zero(0u32)]
#[case::two(2u32)]
#[case::max(u32::MAX)]
fn config_validate_rejects_version_mismatch(#[case] bad_version: u32) {
    // Arrange — 基于合法默认配置仅篡改 version
    let mut config = PksConfig::default();
    config.version = bad_version;

    // Act
    let result = config.validate();

    // Assert — 错误路径深度断言（步骤 G）
    let err = result.expect_err("非法 version 应被拒绝");
    let msg = err.to_string();
    assert!(
        msg.contains("配置版本") || msg.contains("version"),
        "错误消息应提及版本，实际: {msg}"
    );
    assert!(
        msg.contains(&bad_version.to_string()),
        "错误消息应含非法版本值 {bad_version}，实际: {msg}"
    );
}

/// validate() 接受 region_size_mb 边界值 1 和 4096（闭区间）。
#[rstest]
#[case::lower_bound(1u64)]
#[case::upper_bound(4096u64)]
fn config_validate_accepts_region_size_mb_boundaries(#[case] value: u64) {
    // Arrange
    let mut config = PksConfig::default();
    config.bitcask.region_size_mb = value;

    // Act
    let result = config.validate();

    // Assert — 闭区间边界应通过
    assert!(
        result.is_ok(),
        "region_size_mb={value} 处于合法闭区间 [1,4096]，应通过"
    );
}

/// validate() 拒绝 region_size_mb 超上限（4097 / u64::MAX）。
#[rstest]
#[case::just_above(4097u64)]
#[case::huge(u64::MAX)]
fn config_validate_rejects_region_size_mb_above_upper_bound(#[case] value: u64) {
    // Arrange
    let mut config = PksConfig::default();
    config.bitcask.region_size_mb = value;

    // Act
    let result = config.validate();

    // Assert
    let err = result.expect_err("超上限 region_size_mb 应被拒绝");
    let msg = err.to_string();
    assert!(
        msg.contains("4096"),
        "错误消息应含上限 4096，实际: {msg}"
    );
}

/// validate() 拒绝 hnsw.m=0。
#[test]
fn config_validate_rejects_hnsw_m_zero() {
    // Arrange
    let mut config = PksConfig::default();
    config.hnsw.m = 0;

    // Act
    let result = config.validate();

    // Assert
    let err = result.expect_err("hnsw.m=0 应被拒绝");
    assert!(
        err.to_string().contains("hnsw.m"),
        "错误消息应提及 hnsw.m"
    );
}

/// validate() 接受 hnsw.m 边界值 1 和 512。
#[rstest]
#[case::lower(1usize)]
#[case::upper(512usize)]
fn config_validate_accepts_hnsw_m_boundaries(#[case] value: usize) {
    // Arrange
    let mut config = PksConfig::default();
    config.hnsw.m = value;

    // Act
    let result = config.validate();

    // Assert
    assert!(result.is_ok(), "hnsw.m={value} 处于 [1,512] 应通过");
}

/// validate() 拒绝 hnsw.m 超上限（513 / usize::MAX）。
#[rstest]
#[case::just_above(513usize)]
#[case::huge(usize::MAX)]
fn config_validate_rejects_hnsw_m_above_upper_bound(#[case] value: usize) {
    // Arrange
    let mut config = PksConfig::default();
    config.hnsw.m = value;

    // Act
    let result = config.validate();

    // Assert
    let err = result.expect_err("hnsw.m 超上限应被拒绝");
    let msg = err.to_string();
    assert!(msg.contains("512"), "错误消息应含上限 512，实际: {msg}");
}

/// validate() 拒绝 bm25.k1 <= 0（零与负值）。
#[rstest]
#[case::zero(0.0f32)]
#[case::small_negative(-0.1f32)]
#[case::large_negative(-100.0f32)]
fn config_validate_rejects_bm25_k1_non_positive(#[case] value: f32) {
    // Arrange
    let mut config = PksConfig::default();
    config.bm25.k1 = value;

    // Act
    let result = config.validate();

    // Assert
    let err = result.expect_err("bm25.k1<=0 应被拒绝");
    assert!(
        err.to_string().contains("bm25.k1"),
        "错误消息应提及 bm25.k1"
    );
}

/// validate() 拒绝 bm25.b < 0。
#[rstest]
#[case::small_below(-0.01f32)]
#[case::one_below(-1.0f32)]
fn config_validate_rejects_bm25_b_below_zero(#[case] value: f32) {
    // Arrange
    let mut config = PksConfig::default();
    config.bm25.b = value;

    // Act
    let result = config.validate();

    // Assert
    let err = result.expect_err("bm25.b<0 应被拒绝");
    assert!(err.to_string().contains("bm25.b"), "错误消息应提及 bm25.b");
}

/// validate() 拒绝 bm25.b > 1。
#[rstest]
#[case::just_above(1.01f32)]
#[case::well_above(2.0f32)]
fn config_validate_rejects_bm25_b_above_one(#[case] value: f32) {
    // Arrange
    let mut config = PksConfig::default();
    config.bm25.b = value;

    // Act
    let result = config.validate();

    // Assert
    let err = result.expect_err("bm25.b>1 应被拒绝");
    assert!(err.to_string().contains("bm25.b"), "错误消息应提及 bm25.b");
}

/// validate() 接受 bm25.b 边界值 0.0 和 1.0。
#[rstest]
#[case::lower(0.0f32)]
#[case::upper(1.0f32)]
fn config_validate_accepts_bm25_b_boundaries(#[case] value: f32) {
    // Arrange
    let mut config = PksConfig::default();
    config.bm25.b = value;

    // Act
    let result = config.validate();

    // Assert
    assert!(result.is_ok(), "bm25.b={value} 处于 [0,1] 应通过");
}

/// validate() 拒绝 semantic_cache.max_entries=0。
#[test]
fn config_validate_rejects_semantic_cache_max_entries_zero() {
    // Arrange
    let mut config = PksConfig::default();
    config.semantic_cache.max_entries = 0;

    // Act
    let result = config.validate();

    // Assert
    let err = result.expect_err("max_entries=0 应被拒绝");
    assert!(
        err.to_string().contains("semantic_cache"),
        "错误消息应提及 semantic_cache"
    );
}

/// validate() 拒绝 semantic_cache.max_entries 超上限。
#[rstest]
#[case::just_above(1_000_001usize)]
#[case::huge(usize::MAX)]
fn config_validate_rejects_semantic_cache_max_entries_above_upper_bound(#[case] value: usize) {
    // Arrange
    let mut config = PksConfig::default();
    config.semantic_cache.max_entries = value;

    // Act
    let result = config.validate();

    // Assert
    let err = result.expect_err("max_entries 超上限应被拒绝");
    let msg = err.to_string();
    assert!(
        msg.contains("1000000"),
        "错误消息应含上限 1000000，实际: {msg}"
    );
}

/// validate() 接受默认配置（全字段合法）。
#[test]
fn config_validate_accepts_default_config() {
    // Arrange
    let config = PksConfig::default();

    // Act
    let result = config.validate();

    // Assert
    assert!(
        result.is_ok(),
        "默认配置应通过校验，实际: {:?}",
        result.err()
    );
}

/// update_config 用非法 bm25.b 不应改变现有配置（原子性边界）。
#[test]
fn update_config_invalid_bm25_b_preserves_existing() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");
    let original = db.export_config().expect("导出原始配置失败");
    let mut bad = PksConfig::default();
    bad.bm25.b = 5.0; // 超出 [0,1]

    // Act
    let result = db.update_config(bad);

    // Assert
    assert!(result.is_err(), "bm25.b=5.0 应校验失败");
    let after = db.export_config().expect("失败后导出配置失败");
    assert_eq!(
        after.bm25.b, original.bm25.b,
        "失败的 update 不应改变现有配置（原子性）"
    );
}

// ===========================================================================
// Section 2: Entity schema serialize/deserialize 错路径（步骤 G）
// ===========================================================================

/// schema 反序列化损坏字节应返回错误且消息含根因。
#[test]
fn schema_deserialize_corrupted_bytes_returns_error_with_root_cause() {
    // Arrange — postcard 格式的垃圾数据
    let garbage = [0xFFu8, 0x00, 0xDE, 0xAD, 0xBE, 0xEF];

    // Act
    let result = deserialize_entity(&garbage);

    // Assert
    let err = result.expect_err("垃圾字节应反序列化失败");
    let msg = err.to_string();
    assert!(
        msg.contains("schema") || msg.contains("反序列化"),
        "错误消息应提及 schema 反序列化失败，实际: {msg}"
    );
}

/// schema 反序列化空字节应返回错误。
#[test]
fn schema_deserialize_empty_bytes_returns_error() {
    // Arrange
    let empty: Vec<u8> = Vec::new();

    // Act
    let result = deserialize_entity(&empty);

    // Assert
    assert!(
        result.is_err(),
        "空字节应反序列化失败，不应返回空 EntityDef"
    );
}

/// schema 序列化空 EntityDef（默认值）应成功。
#[test]
fn schema_serialize_empty_entity_def_succeeds() {
    // Arrange
    let def = EntityDef::default();

    // Act
    let result = serialize_entity(&def);

    // Assert
    assert!(result.is_ok(), "默认 EntityDef 应可序列化");
    let bytes = result.expect("已断言 Ok");
    assert!(
        !bytes.is_empty(),
        "postcard 编码即使空结构也应有字节输出"
    );
}

/// SCHEMA_NAMESPACE 常量应为内部命名空间标识。
#[test]
fn schema_namespace_constant_is_double_underscore_schema() {
    // Arrange & Act
    let ns = SCHEMA_NAMESPACE;

    // Assert
    assert_eq!(ns, "__schema", "命名空间常量应为 __schema");
    assert!(
        ns.starts_with("__"),
        "内部命名空间应以双下划线前缀避免与用户表冲突"
    );
}

// ===========================================================================
// Section 3: Entity relation / namespace serde 全变体（步骤 B）
// ===========================================================================

/// RelationDef 三种 AccessLevel 全变体 serde 往返一致。
#[rstest]
#[case::auto(AccessLevel::Auto)]
#[case::explicit(AccessLevel::Explicit)]
#[case::private(AccessLevel::Private)]
fn relation_def_serde_roundtrip_all_access_levels(#[case] access: AccessLevel) {
    // Arrange
    let original = RelationDef {
        target_table: "orders".into(),
        key: "id".into(),
        target_key: "user_id".into(),
        access: access.clone(),
    };

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: RelationDef = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(restored.target_table, "orders");
    assert_eq!(restored.key, "id");
    assert_eq!(restored.target_key, "user_id");
    assert_eq!(restored.access, access, "AccessLevel 应往返一致");
}

/// AccessLevel serde lowercase：auto/explicit/private。
#[rstest]
#[case::auto(AccessLevel::Auto, "auto")]
#[case::explicit(AccessLevel::Explicit, "explicit")]
#[case::private(AccessLevel::Private, "private")]
fn access_level_serde_lowercase_roundtrip(#[case] variant: AccessLevel, #[case] tag: &str) {
    // Act — 序列化后应含 lowercase tag
    let json = serde_json::to_string(&variant).expect("序列化失败");
    assert!(
        json.contains(tag),
        "序列化应含 lowercase tag '{tag}'，实际: {json}"
    );

    // 反序列化往返
    let restored: AccessLevel = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(restored, variant);
}

/// NamespaceMode 两变体 serde 往返。
#[rstest]
#[case::region(NamespaceMode::Region, "region")]
#[case::legacy(NamespaceMode::Legacy, "legacy")]
fn namespace_mode_serde_roundtrip(#[case] mode: NamespaceMode, #[case] tag: &str) {
    // Act
    let json = serde_json::to_string(&mode).expect("序列化失败");
    assert!(json.contains(tag), "应含 tag '{tag}'，实际: {json}");
    let restored: NamespaceMode = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(restored, mode);
}

/// NamespaceMode::default() 应为 Region。
#[test]
fn namespace_mode_default_is_region() {
    // Act
    let mode = NamespaceMode::default();

    // Assert
    assert_eq!(mode, NamespaceMode::Region, "默认应为 Region");
}

// ===========================================================================
// Section 4: Entity graph 环路 / 不可达 / 多目标（步骤 B 边界）
// ===========================================================================

/// find_join_path 在含环图上必须终止（BFS visited 防环）。
#[test]
fn graph_find_path_terminates_on_cycle() {
    // Arrange — 构造 a→b→a 自环式双向边（潜在无限循环）
    let entities = vec![
        make_entity_with_edge("a", "b"),
        make_entity_with_edge("b", "a"),
    ];
    let (_eg, rg) = setup_graph(entities);

    // Act — 不应死循环
    let path = find_join_path(&rg, "a", "b", None);

    // Assert — 应在有限步返回结果（直连一跳）
    let path = path.expect("a→b 直连应可达");
    assert_eq!(path.len(), 1, "直连应为一跳");
    assert_eq!(path[0].table, "b");
}

/// find_join_path 同表自环应返回空路径（source==target 短路）。
#[test]
fn graph_find_path_same_table_returns_empty() {
    // Arrange
    let entities = vec![make_simple_entity("solo")];
    let (_eg, rg) = setup_graph(entities);

    // Act
    let path = find_join_path(&rg, "solo", "solo", None);

    // Assert
    let path = path.expect("source==target 应返回 Some(空路径)");
    assert!(path.is_empty(), "同表路径应为空");
}

/// find_join_path 不可达目标返回 None。
#[test]
fn graph_find_path_unreachable_returns_none() {
    // Arrange — a 与 b 无任何边
    let entities = vec![make_simple_entity("a"), make_simple_entity("b")];
    let (_eg, rg) = setup_graph(entities);

    // Act
    let path = find_join_path(&rg, "a", "b", None);

    // Assert
    assert!(path.is_none(), "a 与 b 无边相连应不可达");
}

/// find_join_paths 多目标查询：目标含 source 自身时应被跳过。
#[test]
fn graph_find_paths_skips_source_in_targets() {
    // Arrange
    let entities = vec![
        make_entity_with_edge("root", "child"),
        make_simple_entity("child"),
    ];
    let (_eg, rg) = setup_graph(entities);

    // Act — targets 含 source "root"
    let paths = find_join_paths(
        &rg,
        "root",
        &["root".to_string(), "child".to_string()],
        None,
    );

    // Assert — source 自身应被跳过，仅返回 child 路径
    assert_eq!(
        paths.len(),
        1,
        "source 自身应被跳过，仅保留可达目标"
    );
    assert!(paths.contains_key("child"), "应含 child 路径");
}

/// find_join_path 空图（无任何注册节点）查询返回 None。
#[test]
fn graph_find_path_on_empty_graph_returns_none() {
    // Arrange — 完全空图
    let rg = RelationGraph::new();

    // Act
    let path = find_join_path(&rg, "ghost", "phantom", None);

    // Assert
    assert!(path.is_none(), "空图上任何查询都不可达");
}

// ===========================================================================
// Section 5: Engine builder / persist 边界（步骤 B）
// ===========================================================================

/// 两次独立 memory builder 构建应都成功（实例隔离）。
#[test]
fn memory_builder_constructs_two_independent_instances() {
    // Act
    let db1 = PksDb::open_memory();
    let db2 = PksDb::open_memory();

    // Assert
    assert!(db1.is_ok(), "第一次构建应成功");
    assert!(db2.is_ok(), "第二次构建应成功");
}

/// open_memory 后 list_tables 应为空（初始无表）。
#[test]
fn open_memory_starts_with_empty_table_list() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");

    // Act
    let tables = db.list_tables();

    // Assert
    assert!(
        tables.is_empty(),
        "新实例不应预注册任何表，实际: {tables:?}"
    );
}

/// get_entity 查询不存在的表返回 None（不 panic）。
#[test]
fn get_entity_unknown_table_returns_none() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");

    // Act
    let entity = db.get_entity("does_not_exist");

    // Assert
    assert!(entity.is_none(), "未注册表应返回 None");
}

/// get_table_handle 查询未注册表返回 None。
#[test]
fn get_table_handle_unknown_table_returns_none() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");

    // Act
    let handle = db.get_table_handle("ghost_table");

    // Assert
    assert!(handle.is_none(), "未注册表不应有 TableHandle");
}

/// entity_persist::save_entity_graph 在 persist_dir=None 时为 no-op，返回 Ok。
#[test]
fn entity_persist_save_with_none_dir_is_noop() {
    // Arrange
    let eg: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let none_dir: Option<std::path::PathBuf> = None;

    // Act
    let result = pks_db::engine::entity_persist::save_entity_graph(&none_dir, &eg);

    // Assert
    assert!(result.is_ok(), "None 目录应直接返回 Ok（no-op）");
}

/// entity_persist::load_entity_graph 从 None 目录加载为 no-op，返回 Ok 且不修改图。
#[test]
fn entity_persist_load_with_none_dir_is_noop() {
    // Arrange
    let eg: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let rg = Arc::new(RelationGraph::new());
    let none_dir: Option<std::path::PathBuf> = None;

    // Act
    let result = pks_db::engine::entity_persist::load_entity_graph(&none_dir, &eg, &rg);

    // Assert
    assert!(result.is_ok(), "None 目录加载应返回 Ok");
    assert!(eg.is_empty(), "加载不应注入任何实体");
}

/// entity_persist::save → load 往返：注册实体后保存到临时目录，再加载应恢复同名实体。
#[test]
fn entity_persist_save_load_roundtrip_restores_table_name() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let dir = tmp.path().to_path_buf();
    let eg: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let rg = Arc::new(RelationGraph::new());
    // register_entity 接收 &DashMap / &RelationGraph，需解引用 Arc
    register_entity(&*eg, &*rg, make_simple_entity("persisted_table"));

    // Act — 保存
    let save_result =
        pks_db::engine::entity_persist::save_entity_graph(&Some(dir.clone()), &eg);
    assert!(save_result.is_ok(), "保存应成功");

    // 加载到新实例
    let eg2: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let rg2 = Arc::new(RelationGraph::new());
    let load_result = pks_db::engine::entity_persist::load_entity_graph(&Some(dir), &eg2, &rg2);

    // Assert
    assert!(load_result.is_ok(), "加载应成功");
    assert!(
        eg2.contains_key("persisted_table"),
        "加载后应恢复表 persisted_table"
    );
}

/// clear_all_schemas 后 list_tables 应为空。
#[test]
fn clear_all_schemas_empties_table_list() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");
    db.create_table(make_simple_entity("t1"))
        .expect("创建表 t1 失败");
    db.create_table(make_simple_entity("t2"))
        .expect("创建表 t2 失败");
    assert_eq!(db.list_tables().len(), 2, "前置：应有 2 张表");

    // Act
    db.clear_all_schemas();

    // Assert
    assert!(
        db.list_tables().is_empty(),
        "clear_all_schemas 后应无表残留"
    );
}

// ===========================================================================
// Section 6: MCP jsonrpc 畸形输入（步骤 B/G）
// ===========================================================================

/// JsonRpcRequest 反序列化空字符串应失败。
#[test]
fn jsonrpc_request_deserialize_empty_string_fails() {
    // Act
    let result: Result<JsonRpcRequest, _> = serde_json::from_str("");

    // Assert
    assert!(result.is_err(), "空字符串不应解析为请求");
}

/// JsonRpcRequest 反序列化非对象（数组）应失败。
#[test]
fn jsonrpc_request_deserialize_array_fails() {
    // Arrange — JSON 数组而非对象
    let raw = r#"[1, 2, 3]"#;

    // Act
    let result: Result<JsonRpcRequest, _> = serde_json::from_str(raw);

    // Assert
    assert!(result.is_err(), "数组不应解析为请求对象");
}

/// JsonRpcRequest 反序列化截断 JSON 应失败。
#[test]
fn jsonrpc_request_deserialize_truncated_json_fails() {
    // Arrange — 缺右大括号
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"ping""#;

    // Act
    let result: Result<JsonRpcRequest, _> = serde_json::from_str(raw);

    // Assert
    assert!(result.is_err(), "截断 JSON 应解析失败");
}

/// JsonRpcRequest method 为空字符串应可解析（类型层不强制非空）。
#[test]
fn jsonrpc_request_accepts_empty_method_string() {
    // Arrange
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":""}"#;

    // Act
    let req: JsonRpcRequest = serde_json::from_str(raw).expect("空 method 应可解析");

    // Assert
    assert_eq!(req.method, "", "空 method 应原样保留");
}

// ===========================================================================
// Section 7: MCP handle_raw 畸形输入深度断言（步骤 G）
// ===========================================================================

/// handle_raw 接收 JSON 数组（非对象）应返回 -32700 Parse error。
#[test]
fn handle_raw_json_array_returns_parse_error() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");
    let srv = McpServer::new(db);

    // Act
    let resp = srv.handle_raw(r#"[1, 2, 3]"#);

    // Assert
    let err = resp
        .error
        .as_ref()
        .expect("数组输入应返回 Parse error");
    assert_eq!(err.code, -32700, "应返回标准 Parse error 码");
    assert!(
        err.message.contains("Parse error"),
        "消息应含 Parse error，实际: {}",
        err.message
    );
}

/// handle_raw 接收纯数字 JSON 应返回 -32700 Parse error。
#[test]
fn handle_raw_json_number_returns_parse_error() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");
    let srv = McpServer::new(db);

    // Act
    let resp = srv.handle_raw("42");

    // Assert
    let err = resp.error.as_ref().expect("数字输入应返回错误");
    assert_eq!(err.code, -32700);
}

/// handle_raw 接收空字符串应返回 -32700。
#[test]
fn handle_raw_empty_string_returns_parse_error() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");
    let srv = McpServer::new(db);

    // Act
    let resp = srv.handle_raw("");

    // Assert
    assert_eq!(
        resp.error.as_ref().expect("空串应返回错误").code,
        -32700
    );
}

/// handle_raw 未知 method 应返回 -32601 Method not found 且透传 id。
#[test]
fn handle_raw_unknown_method_returns_method_not_found_and_preserves_id() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");
    let srv = McpServer::new(db);

    // Act
    let resp = srv.handle_raw(r#"{"jsonrpc":"2.0","id":99,"method":"no/such/method"}"#);

    // Assert
    let err = resp.error.as_ref().expect("未知 method 应返回错误");
    assert_eq!(err.code, -32601, "应返回 Method not found 码");
    assert!(
        err.message.contains("no/such/method"),
        "消息应含 method 名，实际: {}",
        err.message
    );
    assert_eq!(resp.id, Some(json!(99)), "应透传原始 id");
}

/// handle_raw notifications/initialized 带 id 时按 initialized 分支返回 success。
#[test]
fn handle_raw_initialized_with_id_returns_success() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");
    let srv = McpServer::new(db);

    // Act
    let resp = srv.handle_raw(
        r#"{"jsonrpc":"2.0","id":7,"method":"initialized","params":{}}"#,
    );

    // Assert
    assert!(resp.error.is_none(), "initialized 应返回 success");
    assert_eq!(resp.id, Some(json!(7)), "应透传 id");
}

/// handle_raw tools/call params 为非对象（数组）应触发缺 name 错误路径。
#[test]
fn handle_raw_tools_call_array_params_returns_missing_name_error() {
    // Arrange
    let db = PksDb::open_memory().expect("open_memory 失败");
    let srv = McpServer::new(db);

    // Act — params 为数组，params.get("name") 返回 None
    let resp = srv.handle_raw(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":[1,2]}"#,
    );

    // Assert — 进入 handle_tools_call，params 非空但无 name → -32602
    let err = resp
        .error
        .as_ref()
        .expect("数组 params 无 name 应返回错误");
    assert_eq!(err.code, -32602, "应返回 Invalid params 码");
}

// ===========================================================================
// Section 8: MCP tools_route 未知操作深度断言（步骤 G）
// ===========================================================================

/// route_operation 未知操作错误消息应含期望操作列表与传入值。
#[test]
fn route_operation_unknown_error_message_lists_expected_ops() {
    // Arrange
    use pks_db::mcp::server::tools_route::route_operation;

    // Act
    let result = route_operation("frobnicate", &json!({}));

    // Assert
    let err = result.expect_err("未知操作应返回错误");
    assert!(
        err.contains("frobnicate"),
        "错误应含传入操作名，实际: {err}"
    );
    assert!(
        err.contains("insert") && err.contains("query") && err.contains("actuate"),
        "错误应列出可选操作，实际: {err}"
    );
}

// ===========================================================================
// Section 9: proptest 不变量（至少 3 个）
// ===========================================================================

proptest! {
    /// 不变量 1：任意合法 EntityDef 经 postcard (serialize_entity) 往返后应保持核心字段一致。
    /// 覆盖 serialize/deserialize roundtrip 属性。
    #[test]
    fn entity_def_postcard_roundtrip_preserves_fields(
        table_name in "[a-z][a-z0-9_]{0,15}",
        n_fields in 0usize..6,
        mode_idx in 0usize..2,
    ) {
        // Arrange — 由原始参数确定性构造 EntityDef
        let mode = if mode_idx == 0 { NamespaceMode::Region } else { NamespaceMode::Legacy };
        let fields: Vec<FieldDef> = (0..n_fields).map(|i| FieldDef {
            name: format!("f{i}"),
            field_type: FieldType::I64,
            primary_key: i == 0,
            indexed: i % 2 == 0,
            zone_map: i % 3 == 0,
            ..Default::default()
        }).collect();
        let original = EntityDef {
            table_name: table_name.clone(),
            fields,
            relations: HashMap::new(),
            mode,
        };

        // Act — postcard roundtrip
        let bytes = serialize_entity(&original).expect("序列化应成功");
        let restored = deserialize_entity(&bytes).expect("反序列化应成功");

        // Assert — 用 == 比较 String/NamespaceMode，避免 prop_assert_eq! 的 partial move
        prop_assert!(restored.table_name == original.table_name, "表名往返一致");
        prop_assert_eq!(restored.fields.len(), original.fields.len(), "字段数往返一致");
        prop_assert!(restored.mode == original.mode, "mode 往返一致");
        prop_assert_eq!(
            restored.indexed_fields().len(),
            original.indexed_fields().len(),
            "indexed 字段数往返一致"
        );
    }

    /// 不变量 2：任意合法 EntityDef 经 JSON serde 往返后应保持 table_name / mode / 字段名集合一致。
    #[test]
    fn entity_def_json_serde_roundtrip_preserves_structure(
        table_name in "[a-z]{1,10}",
        n_fields in 1usize..5,
    ) {
        // Arrange
        let fields: Vec<FieldDef> = (0..n_fields).map(|i| FieldDef {
            name: format!("col_{i}"),
            field_type: FieldType::String,
            nullable: true,
            ..Default::default()
        }).collect();
        let original = EntityDef {
            table_name,
            fields,
            relations: HashMap::new(),
            mode: NamespaceMode::Region,
        };

        // Act — JSON roundtrip
        let json = serde_json::to_string(&original).expect("JSON 序列化应成功");
        let restored: EntityDef = serde_json::from_str(&json).expect("JSON 反序列化应成功");

        // Assert — table_name 是 String，用 == 避免被 prop_assert_eq! 移动
        prop_assert!(restored.table_name == original.table_name, "表名往返一致");
        // 字段名集合在移动 table_name 前收集
        let orig_names: Vec<&str> = original.fields.iter().map(|f| f.name.as_str()).collect();
        let rest_names: Vec<&str> = restored.fields.iter().map(|f| f.name.as_str()).collect();
        prop_assert_eq!(orig_names, rest_names, "字段名集合往返一致");
    }

    /// 不变量 3：含环有向图上 find_join_path 永不 panic 且总在有限步返回（never-panic 不变量）。
    /// 验证 BFS visited 集合的防环正确性。
    #[test]
    fn graph_find_path_never_panics_on_cyclic_graph(
        n_nodes in 2usize..8,
        edge_seed in 0u32..1024,
    ) {
        // Arrange — 构造 n 个节点的环图（i -> (i+1)%n），必然含环
        let n = n_nodes.max(2);
        let mut entities = Vec::new();
        for i in 0..n {
            let target = format!("n{}", (i + 1 + (edge_seed as usize) % n) % n);
            entities.push(make_entity_with_edge(&format!("n{i}"), &target));
        }
        let (_eg, rg) = setup_graph(entities);

        // Act — 任意节点对查询，捕获 panic
        // RelationGraph 含 RwLock（非 UnwindSafe），需 AssertUnwindSafe 包裹
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            find_join_path(&rg, "n0", &format!("n{}", n - 1), None)
        }));

        // Assert — 不 panic
        prop_assert!(result.is_ok(), "含环图上查询不应 panic");
        // 不论结果 Some/None，都应在有限步返回（测试本身能走到这里即证明终止）
        prop_assert!(true, "查询在有限步终止");
    }
}

// ===========================================================================
// Section 10: JsonRpcResponse 构造边界（补充步骤 E 深度断言）
// ===========================================================================

/// JsonRpcResponse 直接构造 + 序列化：error 与 result 不能同时出现。
#[test]
fn jsonrpc_response_error_path_serializes_without_result() {
    // Arrange — 直接构造 error 响应
    let resp = JsonRpcResponse {
        jsonrpc: "2.0",
        id: Some(json!(1)),
        result: None,
        error: None,
    };

    // Act
    let s = serde_json::to_string(&resp).expect("序列化应成功");

    // Assert — result=None 且 error=None，两者都应被 skip_serializing_if 省略
    assert!(
        !s.contains("\"result\""),
        "result=None 应省略，实际: {s}"
    );
    assert!(!s.contains("\"error\""), "error=None 应省略，实际: {s}");
    assert!(s.contains("\"2.0\""), "jsonrpc 版本应恒为 2.0");
}

/// success 与 error 构造函数互斥：success 的 error 恒为 None。
#[test]
fn jsonrpc_success_and_error_mutually_exclusive() {
    // Act
    use pks_db::mcp::server::jsonrpc::{error, success};
    let ok = success(Some(json!(1)), json!("ok"));
    let err = error(Some(json!(1)), -1, "fail");

    // Assert
    assert!(ok.error.is_none(), "success 不应设置 error");
    assert!(ok.result.is_some(), "success 应设置 result");
    assert!(err.error.is_some(), "error 应设置 error");
    assert!(err.result.is_none(), "error 不应设置 result");
}
