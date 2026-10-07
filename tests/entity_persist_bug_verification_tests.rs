//! Entity Persist 模块Bug猎杀测试
//!
//! 目标模块：
//! - executor/entity_persist.rs: 持久化功能
//!
//! 攻击性测试重点：
//! 1. 路径遍历漏洞 (../../../etc/passwd)
//! 2. 原子写入缺陷 (数据损坏)
//! 3. 错误处理缺失 (静默失败)
//! 4. 并发安全性 (竞态条件)
//! 5. 边界条件 (空值/特殊字符)
//! 6. 资源泄漏 (文件句柄)

use pks_db::executor::entity_persist::{
    clear_entity_schemas, delete_entity_schema, load_entity_graph, save_entity_graph,
};
use pks_db::entity::{EntityDef, RelationGraph};
use dashmap::DashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::TempDir;

// ========================================
// Bug #1: 路径遍历漏洞验证 (CRITICAL)
// ========================================

#[test]
fn test_bug_path_traversal_attack() {
    // 测试路径遍历攻击：尝试写入系统文件
    let temp_dir = TempDir::new().unwrap();
    let persist_dir = Some(temp_dir.path().to_path_buf());
    let entity_graph = Arc::new(DashMap::new());

    // 创建包含路径遍历的实体名
    let malicious_entity = create_test_entity("../../../etc/malicious");
    entity_graph.insert("../../../etc/malicious".to_string(), malicious_entity);

    let result = save_entity_graph(&persist_dir, &entity_graph);

    // 检查是否成功创建了恶意文件
    let malicious_path = temp_dir
        .path()
        .join("schemas")
        .join("../../../etc/malicious.json");
    let escaped_path = temp_dir
        .path()
        .join("schemas")
        .join("etc")
        .join("malicious.json");

    println!("Result: {:?}", result);
    println!("Malicious path exists: {}", malicious_path.exists());
    println!("Escaped path exists: {}", escaped_path.exists());

    // 应该拒绝路径遍历攻击，但实际可能创建了文件
    assert!(
        !malicious_path.exists(),
        "路径遍历攻击成功 - 严重安全漏洞！"
    );
    assert!(!escaped_path.exists(), "路径被转义但仍逃逸出schemas目录");
}

#[test]
fn test_bug_absolute_path_attack() {
    // 测试绝对路径攻击
    let temp_dir = TempDir::new().unwrap();
    let persist_dir = Some(temp_dir.path().to_path_buf());
    let entity_graph = Arc::new(DashMap::new());

    // 尝试用绝对路径创建实体
    let malicious_entity = create_test_entity("/etc/passwd");
    entity_graph.insert("/etc/passwd".to_string(), malicious_entity);

    let result = save_entity_graph(&persist_dir, &entity_graph);

    println!("Absolute path attack result: {:?}", result);

    // 应该拒绝绝对路径
    let system_path = PathBuf::from("/etc/passwd.json");
    assert!(!system_path.exists(), "绝对路径攻击成功！");
}

#[test]
fn test_bug_null_byte_injection() {
    // 测试空字节注入攻击
    let temp_dir = TempDir::new().unwrap();
    let persist_dir = Some(temp_dir.path().to_path_buf());
    let entity_graph = Arc::new(DashMap::new());

    // 创建包含空字节的实体名
    let malicious_name = "safe\0malicious";
    let malicious_entity = create_test_entity(malicious_name);
    entity_graph.insert(malicious_name.to_string(), malicious_entity);

    let result = save_entity_graph(&persist_dir, &entity_graph);

    println!("Null byte injection result: {:?}", result);

    // 检查是否创建了两个文件（safe.json 和 malicious.json）
    let schemas_dir = temp_dir.path().join("schemas");
    if schemas_dir.exists() {
        let files: Vec<_> = std::fs::read_dir(&schemas_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .collect();

        println!("Created files: {:?}", files);
        assert!(
            !files
                .iter()
                .any(|f| f.to_string_lossy().contains("malicious")),
            "空字节注入成功创建了额外文件"
        );
    }
}

// ========================================
// Bug #2: 原子写入缺陷验证 (HIGH)
// ========================================

#[test]
fn test_bug_atomic_write_failure_corruption() {
    // 测试写入过程中的数据损坏
    let temp_dir = TempDir::new().unwrap();
    let persist_dir = Some(temp_dir.path().to_path_buf());
    let entity_graph = Arc::new(DashMap::new());

    // 创建大型实体图，增加写入失败概率
    for i in 0..1000 {
        let entity = create_test_entity(&format!("table_{}", i));
        entity_graph.insert(format!("table_{}", i), entity);
    }

    // 直接测试大型写入
    let result = save_entity_graph(&persist_dir, &entity_graph);

    println!("Large write result: {:?}", result);

    // 检查文件是否完整
    let schema_file = temp_dir.path().join("schemas").join("entity_graph.json");
    if schema_file.exists() {
        let content = std::fs::read_to_string(&schema_file).unwrap();
        println!("Large write content length: {}", content.len());

        // 检查JSON是否完整
        let is_valid_json = serde_json::from_str::<serde_json::Value>(&content).is_ok();
        assert!(is_valid_json, "大型写入后JSON应该完整");
    }
}

#[test]
fn test_bug_concurrent_write_race() {
    // 测试并发写入竞态条件
    let temp_dir = Arc::new(TempDir::new().unwrap());
    let persist_dir = Some(temp_dir.path().to_path_buf());

    let handles: Vec<_> = (0..10)
        .map(|i| {
            let _temp_dir = temp_dir.clone();
            let persist_dir = persist_dir.clone();

            std::thread::spawn(move || {
                let entity_graph = Arc::new(DashMap::new());
                let entity = create_test_entity(&format!("table_{}", i));
                entity_graph.insert(format!("table_{}", i), entity);

                save_entity_graph(&persist_dir, &entity_graph)
            })
        })
        .collect();

    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    println!("Concurrent write results: {:?}", results);

    // 检查文件是否损坏
    let schema_file = temp_dir.path().join("schemas").join("entity_graph.json");
    if schema_file.exists() {
        let content = std::fs::read_to_string(&schema_file).unwrap();
        let is_valid = serde_json::from_str::<serde_json::Value>(&content).is_ok();
        assert!(is_valid, "并发写入导致JSON损坏");
    }
}

// ========================================
// Bug #3: 错误处理缺失验证 (MEDIUM)
// ========================================

#[test]
fn test_bug_delete_error_silent_failure() {
    // 测试删除操作错误被静默忽略
    let persist_dir = Some(PathBuf::from("/nonexistent/directory/path"));

    // 这个调用应该失败，但函数返回 () 所以无法检测
    delete_entity_schema(&persist_dir, "test_table");

    // 无法验证错误，证明了bug：错误处理缺失
    println!("delete_entity_schema 错误处理缺失 - 静默失败");
}

#[test]
fn test_bug_clear_error_silent_failure() {
    // 测试清空操作错误被静默忽略
    let persist_dir = Some(PathBuf::from("/nonexistent/directory/path"));

    // 同样静默失败
    clear_entity_schemas(&persist_dir);

    println!("clear_entity_schemas 错误处理缺失 - 静默失败");
}

#[test]
fn test_bug_save_to_readonly_directory() {
    // 测试写入只读目录的错误处理
    let temp_dir = TempDir::new().unwrap();
    let schemas_dir = temp_dir.path().join("schemas");

    // 创建schemas目录并设置为只读
    std::fs::create_dir_all(&schemas_dir).unwrap();
    let mut perms = std::fs::metadata(&schemas_dir).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&schemas_dir, perms.clone()).unwrap();

    let persist_dir = Some(temp_dir.path().to_path_buf());
    let entity_graph = Arc::new(DashMap::new());
    let entity = create_test_entity("test");
    entity_graph.insert("test".to_string(), entity);

    let result = save_entity_graph(&persist_dir, &entity_graph);

    println!("Save to readonly dir result: {:?}", result);

    // 应该返回错误，但需要验证实际行为
    // 清理：恢复权限

    std::fs::set_permissions(&schemas_dir, perms).unwrap();
}

// ========================================
// Bug #4: 边界条件和特殊字符验证
// ========================================

#[test]
fn test_bug_empty_table_name() {
    // 测试空表名
    let temp_dir = TempDir::new().unwrap();
    let persist_dir = Some(temp_dir.path().to_path_buf());
    let entity_graph = Arc::new(DashMap::new());

    let empty_entity = create_test_entity("");
    entity_graph.insert("".to_string(), empty_entity);

    let result = save_entity_graph(&persist_dir, &entity_graph);

    println!("Empty table name result: {:?}", result);

    // 检查是否创建了空文件名的文件
    let empty_file = temp_dir.path().join("schemas").join(".json");
    println!("Empty file exists: {}", empty_file.exists());

    assert!(!empty_file.exists(), "空表名创建了空文件名");
}

#[test]
fn test_bug_special_characters_in_table_name() {
    // 测试特殊字符
    let temp_dir = TempDir::new().unwrap();
    let persist_dir = Some(temp_dir.path().to_path_buf());
    let entity_graph = Arc::new(DashMap::new());

    let special_names: Vec<String> = vec![
        "con".to_string(),
        "prn".to_string(),
        "aux".to_string(),
        "nul".to_string(), // Windows保留名称
        "file.txt".to_string(),
        "file.dat".to_string(), // 伪装扩展名
        "file💣".to_string(),   // Unicode表情
        "a".repeat(300),        // 超长文件名
    ];

    for name in &special_names {
        let entity = create_test_entity(name);
        entity_graph.insert(name.clone(), entity);
    }

    let result = save_entity_graph(&persist_dir, &entity_graph);

    println!("Special characters result: {:?}", result);

    // 检查哪些文件被创建
    let schemas_dir = temp_dir.path().join("schemas");
    if schemas_dir.exists() {
        let files: Vec<_> = std::fs::read_dir(&schemas_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .collect();

        println!("Files with special names: {:?}", files);
    }
}

#[test]
fn test_bug_unicode_homograph_attack() {
    // 测试Unicode同形字符攻击
    let temp_dir = TempDir::new().unwrap();
    let persist_dir = Some(temp_dir.path().to_path_buf());
    let entity_graph = Arc::new(DashMap::new());

    // 使用西里尔字母 'а' 看起来像拉丁字母 'a'
    let homograph_name = "admin"; // 西里尔字母
    let entity = create_test_entity(homograph_name);
    entity_graph.insert(homograph_name.to_string(), entity);

    let result = save_entity_graph(&persist_dir, &entity_graph);

    println!("Unicode homograph result: {:?}", result);

    // 检查文件名编码
    let schemas_dir = temp_dir.path().join("schemas");
    if schemas_dir.exists() {
        let files: Vec<_> = std::fs::read_dir(&schemas_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();

        println!("Files with unicode: {:?}", files);
    }
}

// ========================================
// Bug #5: 并发安全性验证
// ========================================

#[test]
fn test_bug_load_save_race_condition() {
    // 测试加载和保存的竞态条件
    let temp_dir = Arc::new(TempDir::new().unwrap());
    let persist_dir = Some(temp_dir.path().to_path_buf());
    let entity_graph = Arc::new(DashMap::new());
    let relation_graph = Arc::new(RelationGraph::new());

    // 初始化数据
    let entity = create_test_entity("initial");
    entity_graph.insert("initial".to_string(), entity);
    save_entity_graph(&persist_dir, &entity_graph).unwrap();

    // 并发执行加载和保存
    let handles: Vec<_> = (0..20)
        .map(|i| {
            let _temp_dir = temp_dir.clone();
            let persist_dir = persist_dir.clone();
            let entity_graph = Arc::clone(&entity_graph);
            let relation_graph = Arc::clone(&relation_graph);

            std::thread::spawn(move || {
                if i % 2 == 0 {
                    let entity = create_test_entity(&format!("table_{}", i));
                    entity_graph.insert(format!("table_{}", i), entity);
                    save_entity_graph(&persist_dir, &entity_graph)
                } else {
                    load_entity_graph(&persist_dir, &entity_graph, &relation_graph)
                }
            })
        })
        .collect();

    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    println!("Load/save race results: {:?}", results);

    // 检查是否有错误或数据损坏
    let schema_file = temp_dir.path().join("schemas").join("entity_graph.json");
    if schema_file.exists() {
        let content = std::fs::read_to_string(&schema_file).unwrap();
        let is_valid = serde_json::from_str::<serde_json::Value>(&content).is_ok();
        assert!(is_valid, "竞态条件导致JSON损坏");
    }
}

// ========================================
// Bug #6: 数据完整性和验证
// ========================================

#[test]
fn test_bug_load_malformed_json() {
    // 测试加载损坏的JSON文件
    let temp_dir = TempDir::new().unwrap();
    let persist_dir = Some(temp_dir.path().to_path_buf());

    // 创建损坏的JSON文件
    let schemas_dir = temp_dir.path().join("schemas");
    std::fs::create_dir_all(&schemas_dir).unwrap();
    let malformed_json = r#"{"entities": [{"table_name": "test", "broken": "}]}"#;
    let json_file = schemas_dir.join("entity_graph.json");
    std::fs::write(&json_file, malformed_json).unwrap();

    let entity_graph = Arc::new(DashMap::new());
    let relation_graph = Arc::new(RelationGraph::new());

    let result = load_entity_graph(&persist_dir, &entity_graph, &relation_graph);

    println!("Load malformed JSON result: {:?}", result);

    // 应该返回错误，但需要检查是否导致panic或数据损坏
    assert!(result.is_err(), "损坏的JSON应该导致错误");
}

#[test]
fn test_bug_load_empty_json_array() {
    // 测试加载空实体数组
    let temp_dir = TempDir::new().unwrap();
    let persist_dir = Some(temp_dir.path().to_path_buf());

    let schemas_dir = temp_dir.path().join("schemas");
    std::fs::create_dir_all(&schemas_dir).unwrap();
    let empty_json = r#"{"entities": []}"#;
    let json_file = schemas_dir.join("entity_graph.json");
    std::fs::write(&json_file, empty_json).unwrap();

    let entity_graph = Arc::new(DashMap::new());
    let relation_graph = Arc::new(RelationGraph::new());

    let result = load_entity_graph(&persist_dir, &entity_graph, &relation_graph);

    println!("Load empty JSON result: {:?}", result);

    // 空数组应该有效
    assert!(result.is_ok(), "空实体数组应该有效");
    assert_eq!(entity_graph.len(), 0, "加载空数组后应该没有实体");
}

// ========================================
// 辅助函数
// ========================================

fn create_test_entity(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.to_string(),
        cluster_by: None,
        fields: vec![],
        relations: std::collections::HashMap::new(),
        mode: Default::default(),
        checks: std::collections::HashMap::new(),
    foreign_keys: std::collections::HashMap::new(),
    indexes: std::collections::HashMap::new(),
}
}

fn setup_temp_dir() -> (TempDir, PathBuf) {
    let temp_dir = TempDir::new().unwrap();
    let persist_dir = temp_dir.path().to_path_buf();
    (temp_dir, persist_dir)
}
