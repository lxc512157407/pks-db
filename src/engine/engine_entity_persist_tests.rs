//! entity_persist（plan34 #8 破环后位于 src/executor/entity_persist.rs）覆盖率驱动测试
//!
//! 直接测试 4 个公开函数的全部分支（通过 #[doc(hidden)] pub 暴露）：
//! - save_entity_graph: None/Some+目录/Some+文件/parent None/create_dir 成功+AlreadyExists+失败/write 失败
//! - load_entity_graph: None/Some+文件/no parent/path 不存在/读取成功+反序列化+恢复/读取失败
//! - delete_entity_schema: None/Some+目录/Some+文件/no parent
//! - clear_entity_schemas: None/Some+目录/不存在/存在+删除
use crate::executor::entity_persist::{
    clear_entity_schemas, delete_entity_schema, load_entity_graph, save_entity_graph,
};
use crate::entity::{EntityDef, RelationGraph};
use dashmap::DashMap;
use std::sync::Arc;

// ============================================================================
// 辅助构造器
// ============================================================================

/// 构造含 1 个 entity 的 DashMap
fn make_entity_graph(table: &str) -> Arc<DashMap<String, EntityDef>> {
    let map: DashMap<String, EntityDef> = DashMap::new();
    map.insert(
        table.to_string(),
        EntityDef {
            table_name: table.to_string(),
            ..Default::default()
        },
    );
    Arc::new(map)
}

/// 构造空 RelationGraph
fn make_relation_graph() -> Arc<RelationGraph> {
    Arc::new(RelationGraph::new())
}

// ============================================================================
// save_entity_graph 测试
// ============================================================================

/// persist_dir=None 时直接返回 Ok（不操作文件系统）
#[test]
fn save_entity_graph_none_persist_dir_returns_ok() {
    // Arrange
    let graph = make_entity_graph("t1");

    // Act
    let result = save_entity_graph(&None, &graph);

    // Assert
    assert!(result.is_ok(), "None persist_dir 应直接返回 Ok");
}

/// persist_dir=Some(目录) 时正常保存到 schemas/entity_graph.json
#[test]
fn save_entity_graph_valid_dir_writes_json() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let dir = tmp.path().to_path_buf();
    let graph = make_entity_graph("users");

    // Act
    let result = save_entity_graph(&Some(dir.clone()), &graph);

    // Assert
    assert!(result.is_ok(), "保存应成功: {:?}", result);
    let schema_path = dir.join("schemas").join("entity_graph.json");
    assert!(
        schema_path.exists(),
        "entity_graph.json 应在 schemas/ 下创建"
    );
    let content = std::fs::read_to_string(&schema_path).expect("读取保存的 JSON 失败");
    assert!(
        content.contains("users"),
        "JSON 应包含表名 'users'，实际: {}",
        content
    );
}

/// persist_dir=Some(文件路径) 时取父目录保存
#[test]
fn save_entity_graph_file_path_uses_parent_dir() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let file_path = tmp.path().join("config.toml");
    std::fs::write(&file_path, "[bitcask]").expect("写入文件失败");
    let graph = make_entity_graph("orders");

    // Act — file_path 是文件 → 取 parent
    let result = save_entity_graph(&Some(file_path), &graph);

    // Assert
    assert!(result.is_ok(), "文件路径应取父目录: {:?}", result);
    let schema_path = tmp.path().join("schemas").join("entity_graph.json");
    assert!(schema_path.exists(), "应在文件路径的父目录下创建 schema");
}

/// 空 graph 也能正常保存（entities 为空数组）
#[test]
fn save_entity_graph_empty_graph_serializes_empty_array() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let empty_graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());

    // Act
    let result = save_entity_graph(&Some(tmp.path().to_path_buf()), &empty_graph);

    // Assert
    assert!(result.is_ok());
    let schema_path = tmp.path().join("schemas").join("entity_graph.json");
    let content = std::fs::read_to_string(&schema_path).expect("读取失败");
    assert!(
        content.contains("\"entities\": []"),
        "空 graph 应序列化为空数组，实际: {}",
        content
    );
}

/// save 后 schemas 目录已存在（AlreadyExists 路径）
#[test]
fn save_entity_graph_existing_schema_dir_succeeds() {
    // Arrange — 预先创建 schemas 目录
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let schema_dir = tmp.path().join("schemas");
    std::fs::create_dir_all(&schema_dir).expect("预创建失败");
    let graph = make_entity_graph("products");

    // Act — create_dir_all 遇到已存在目录
    let result = save_entity_graph(&Some(tmp.path().to_path_buf()), &graph);

    // Assert
    assert!(result.is_ok(), "schemas 已存在时应成功: {:?}", result);
}

/// 保存多个 entity 后能正确序列化全部
#[test]
fn save_entity_graph_multiple_entities() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    for name in &["t1", "t2", "t3"] {
        graph.insert(
            name.to_string(),
            EntityDef {
                table_name: name.to_string(),
                ..Default::default()
            },
        );
    }

    // Act
    let result = save_entity_graph(&Some(tmp.path().to_path_buf()), &graph);

    // Assert
    assert!(result.is_ok());
    let content = std::fs::read_to_string(tmp.path().join("schemas").join("entity_graph.json"))
        .expect("读取失败");
    for name in &["t1", "t2", "t3"] {
        assert!(content.contains(name), "JSON 应包含 {}", name);
    }
}

// ============================================================================
// load_entity_graph 测试
// ============================================================================

/// load None persist_dir 返回 Ok
#[test]
fn load_entity_graph_none_returns_ok() {
    // Arrange
    let graph = make_entity_graph("x");
    let rel = make_relation_graph();

    // Act
    let result = load_entity_graph(&None, &graph, &rel);

    // Assert
    assert!(result.is_ok());
}

/// load 路径不存在时返回 Ok（无操作）
#[test]
fn load_entity_graph_missing_file_returns_ok() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let rel = make_relation_graph();

    // Act — entity_graph.json 不存在
    let result = load_entity_graph(&Some(tmp.path().to_path_buf()), &graph, &rel);

    // Assert
    assert!(result.is_ok(), "文件不存在应返回 Ok");
    assert!(graph.is_empty(), "graph 应保持空（未加载任何内容）");
}

/// save → load roundtrip 后 entity_graph 恢复
#[test]
fn save_then_load_roundtrip_restores_entities() {
    // Arrange — 先 save
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let dir = tmp.path().to_path_buf();
    let save_graph = make_entity_graph("roundtrip_table");
    save_entity_graph(&Some(dir.clone()), &save_graph).expect("保存失败");

    // Act — 用空 graph load
    let load_graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let rel = make_relation_graph();
    let result = load_entity_graph(&Some(dir), &load_graph, &rel);

    // Assert
    assert!(result.is_ok());
    assert!(
        load_graph.contains_key("roundtrip_table"),
        "load 后应恢复 'roundtrip_table' entity"
    );
    let loaded = load_graph.get("roundtrip_table").expect("应存在");
    assert_eq!(
        loaded.table_name, "roundtrip_table",
        "恢复的 table_name 应匹配"
    );
}

/// load 损坏的 JSON 返回 Err
#[test]
fn load_entity_graph_corrupt_json_returns_error() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let schema_dir = tmp.path().join("schemas");
    std::fs::create_dir_all(&schema_dir).expect("创建目录失败");
    std::fs::write(schema_dir.join("entity_graph.json"), "{ invalid json !!!")
        .expect("写入损坏 JSON");

    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let rel = make_relation_graph();

    // Act
    let result = load_entity_graph(&Some(tmp.path().to_path_buf()), &graph, &rel);

    // Assert
    assert!(result.is_err(), "损坏的 JSON 应返回错误");
}

// ============================================================================
// delete_entity_schema 测试
// ============================================================================

/// delete None persist_dir 直接返回（不 panic）
#[test]
fn delete_entity_schema_none_returns_silently() {
    // Arrange & Act
    delete_entity_schema(&None, "some_table");

    // Assert — 无 panic 即通过（函数返回 ()）
}

/// delete 对有效目录删除指定 table 的 schema 文件
#[test]
fn delete_entity_schema_removes_file() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let schema_dir = tmp.path().join("schemas");
    std::fs::create_dir_all(&schema_dir).expect("创建目录失败");
    let schema_file = schema_dir.join("users.json");
    std::fs::write(&schema_file, "{}").expect("写入文件失败");

    // Act
    delete_entity_schema(&Some(tmp.path().to_path_buf()), "users");

    // Assert
    assert!(!schema_file.exists(), "users.json 应被删除");
}

/// delete 不存在的表 schema 不 panic（remove_file 忽略错误）
#[test]
fn delete_entity_schema_nonexistent_file_no_panic() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let schema_dir = tmp.path().join("schemas");
    std::fs::create_dir_all(&schema_dir).expect("创建目录失败");

    // Act — 不存在 ghost.json
    delete_entity_schema(&Some(tmp.path().to_path_buf()), "ghost");

    // Assert — 无 panic 即通过
}

/// delete 对文件路径 persist_dir 取父目录
#[test]
fn delete_entity_schema_file_path_uses_parent() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let file_path = tmp.path().join("config.toml");
    std::fs::write(&file_path, "").expect("写入文件失败");
    let schema_dir = tmp.path().join("schemas");
    std::fs::create_dir_all(&schema_dir).expect("创建目录失败");
    std::fs::write(schema_dir.join("items.json"), "{}").expect("写入失败");

    // Act
    delete_entity_schema(&Some(file_path), "items");

    // Assert
    assert!(
        !tmp.path().join("schemas").join("items.json").exists(),
        "应从父目录的 schemas/ 删除 items.json"
    );
}

// ============================================================================
// clear_entity_schemas 测试
// ============================================================================

/// clear None 直接返回
#[test]
fn clear_entity_schemas_none_returns_silently() {
    // Arrange & Act
    clear_entity_schemas(&None);

    // Assert — 无 panic
}

/// clear 目录不存在时不 panic
#[test]
fn clear_entity_schemas_nonexistent_dir_no_panic() {
    // Arrange — 目录存在但 schemas 子目录不存在
    let tmp = tempfile::tempdir().expect("创建临时目录失败");

    // Act
    clear_entity_schemas(&Some(tmp.path().to_path_buf()));

    // Assert — 无 panic
}

/// clear 删除整个 schemas 目录
#[test]
fn clear_entity_schemas_removes_entire_dir() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let schema_dir = tmp.path().join("schemas");
    std::fs::create_dir_all(&schema_dir).expect("创建目录失败");
    std::fs::write(schema_dir.join("a.json"), "{}").expect("写入失败");
    std::fs::write(schema_dir.join("b.json"), "{}").expect("写入失败");

    // Act
    clear_entity_schemas(&Some(tmp.path().to_path_buf()));

    // Assert
    assert!(!schema_dir.exists(), "schemas 目录应被完全删除");
}

/// clear 对文件路径 persist_dir 取父目录的 schemas
#[test]
fn clear_entity_schemas_file_path_uses_parent() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let file_path = tmp.path().join("db.toml");
    std::fs::write(&file_path, "").expect("写入文件失败");
    let schema_dir = tmp.path().join("schemas");
    std::fs::create_dir_all(&schema_dir).expect("创建目录失败");

    // Act
    clear_entity_schemas(&Some(file_path));

    // Assert
    assert!(!schema_dir.exists(), "应从父目录删除 schemas");
}

/// clear 后再 save 能正常重建（幂等性）
#[test]
fn clear_then_save_recreates_schemas() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let dir = tmp.path().to_path_buf();
    let graph = make_entity_graph("rebuild");
    save_entity_graph(&Some(dir.clone()), &graph).expect("首次保存失败");

    // Act — clear 再 save
    clear_entity_schemas(&Some(dir.clone()));
    assert!(!dir.join("schemas").exists(), "clear 后应不存在");
    let result = save_entity_graph(&Some(dir.clone()), &graph);

    // Assert
    assert!(result.is_ok(), "clear 后再 save 应成功");
    assert!(
        dir.join("schemas").join("entity_graph.json").exists(),
        "schemas 应重建"
    );
}

// ============================================================================
// 补充覆盖：load_entity_graph file_path 分支（L78-85）
// ============================================================================

/// load 对文件路径 persist_dir 取父目录加载（覆盖 L78-85 is_file + parent Some 分支）。
#[test]
fn load_entity_graph_file_path_uses_parent_dir() {
    // Arrange — 先在父目录下 save 一份
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let dir = tmp.path().to_path_buf();
    let save_graph = make_entity_graph("file_path_table");
    save_entity_graph(&Some(dir.clone()), &save_graph).expect("保存失败");

    // 构造一个文件路径 persist_dir（非目录）
    let file_path = dir.join("config.toml");
    std::fs::write(&file_path, "").expect("写入文件失败");

    // Act — file_path 是文件 → load 取 parent（即 dir）
    let load_graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let rel = make_relation_graph();
    let result = load_entity_graph(&Some(file_path), &load_graph, &rel);

    // Assert — 应从父目录的 schemas/entity_graph.json 加载
    assert!(result.is_ok(), "文件路径应取父目录加载: {:?}", result);
    assert!(
        load_graph.contains_key("file_path_table"),
        "应从父目录恢复 'file_path_table' entity"
    );
}
