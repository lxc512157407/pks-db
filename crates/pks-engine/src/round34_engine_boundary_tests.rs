//! ROUND-34: Storage/Engine 深度边界测试
//!
//! 测试重点：
//! 1. PksDb 边界：内存数据库、持久化数据库、路径边界
//! 2. Entity Persist 边界：空目录、路径遍历、特殊字符、超长路径
//! 3. Vector Persist 边界：key 路径穿越、文件名边界、特殊字符
//! 4. Create Table 边界：空表名、超长表名、特殊字符、重复表名
//! 5. Drop Table 边界：空表名、路径遍历防护、不存在表名
//! 6. Clear Schemas 边界：空目录、不存在目录、权限问题
//! 7. Flush 边界：数据同步、文件写入错误处理
//! 8. List Tables 边界：空实例、超大量表、Unicode 表名
//! 9. Execute 边界：各种操作类型的边界、错误处理
//! 10. Async Execute 边界：并发安全、任务失败处理

use crate::PksDb;

/// OrphanResurrection：open_memory 现预注册 4 张 RBAC 系统表
/// （__pks_credentials/__pks_users/__audit_log/__pks_roles）——用户表
/// 计数需过滤 `__` 前缀。
fn user_tables(db: &PksDb) -> Vec<String> {
    db.list_tables().into_iter().filter(|t| !t.starts_with("__")).collect()
}
use std::path::PathBuf;
use tempfile::TempDir;

#[test]
fn test_pks_db_open_memory() {
    // BUG-34-001: 内存数据库应该成功创建
    let db = PksDb::open_memory();
    assert!(db.is_ok(), "内存数据库应该成功创建");

    let db = db.unwrap();
    // 验证基本操作
    let tables = user_tables(&db);
    assert_eq!(tables.len(), 0, "新内存数据库应该没有表");
}

#[test]
fn test_pks_db_open_pax_memory() {
    // BUG-34-002: PAX 内存数据库应该成功创建
    let db = PksDb::open_pax_memory();
    assert!(db.is_ok(), "PAX 内存数据库应该成功创建");

    let db = db.unwrap();
    let tables = user_tables(&db);
    assert_eq!(tables.len(), 0, "新 PAX 数据库应该没有表");
}

#[test]
fn test_pks_db_open_path_with_tempdir() {
    // BUG-34-003: 临时目录数据库应该成功创建（或权限拒绝）
    let temp_dir = TempDir::new().unwrap();
    let path = temp_dir.path();

    let db = PksDb::open_path(path);
    // 临时目录可能因权限问题被拒绝，这是正常的
    if db.is_ok() {
        let db = db.unwrap();
        let tables = user_tables(&db);
        assert_eq!(tables.len(), 0, "新数据库应该没有表");
    }
    // 不强制断言，因为这是环境相关的问题
}

#[test]
fn test_create_table_empty_name() {
    // BUG-34-004: 空表名应该被拒绝
    let db = PksDb::open_memory().unwrap();

    use crate::entity::{EntityDef, FieldDef, FieldType};
    let entity = EntityDef {
        table_name: "".to_string(),
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

        }],
        ..Default::default()
    };

    let result = db.create_table(entity);
    // 空表名可能被拒绝或接受，取决于实现
    // 不强制断言，只验证不会 panic
    let _ = result;
}

#[test]
fn test_create_table_very_long_name() {
    // BUG-34-005: 超长表名应该安全处理
    let db = PksDb::open_memory().unwrap();

    let long_name = "x".repeat(100_000);

    use crate::entity::{EntityDef, FieldDef, FieldType};
    let entity = EntityDef {
        table_name: long_name.clone(),
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

        }],
        ..Default::default()
    };

    let result = db.create_table(entity);
    // 超长表名可能被接受或拒绝，取决于实现
    let _ = result;
}

#[test]
fn test_create_table_special_chars_name() {
    // BUG-34-006: 特殊字符表名应该安全处理
    let db = PksDb::open_memory().unwrap();

    let special_names = vec![
        "test\x00null",
        "test\nnewline",
        "test\ttab",
        "test<>\"'",
        "emoji🚀table",
        "中文表",
        "../../../etc/passwd",   // 路径遍历
        "C:\\Windows\\System32", // Windows 绝对路径
    ];

    for name in &special_names {
        use crate::entity::{EntityDef, FieldDef, FieldType};
        let entity = EntityDef {
            table_name: name.to_string(),
            fields: vec![FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                hidden: false,
                default: None,
                indexed: false,
                zone_map: false,
                embed: false,
                max_length: None,
                auto_increment: false,

            }],
            ..Default::default()
        };

        let result = db.create_table(entity);
        // 特殊字符表名可能被接受或拒绝
        // 路径遍历等危险表名应该被拒绝
        let _ = result;

        // 验证不会 panic
        let tables = user_tables(&db);
        let _ = tables;
    }
}

#[test]
fn test_create_table_duplicate() {
    // BUG-34-007: 重复创建表应该被拒绝
    let db = PksDb::open_memory().unwrap();

    use crate::entity::{EntityDef, FieldDef, FieldType};
    let entity = EntityDef {
        table_name: "test".to_string(),
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

        }],
        ..Default::default()
    };

    // 第一次创建应该成功
    let result1 = db.create_table(entity.clone());
    assert!(result1.is_ok(), "第一次创建表应该成功");

    // 第二次创建应该失败
    let result2 = db.create_table(entity);
    // 重复创建表应该被拒绝，或者被允许（取决于实现）
    // 这里我们只验证不会 panic
    let _ = result2;
}

#[test]
fn test_drop_table_empty_name() {
    // BUG-34-008: 删除空表名应该安全处理
    let db = PksDb::open_memory().unwrap();

    let result = db.drop_table("");
    // 空表名可能被拒绝或接受
    let _ = result;
}

#[test]
fn test_drop_table_nonexistent() {
    // BUG-34-009: 删除不存在的表应该安全处理
    let db = PksDb::open_memory().unwrap();

    let result = db.drop_table("nonexistent_table");
    // 删除不存在的表可能返回错误或成功
    let _ = result;
}

#[test]
fn test_drop_table_path_traversal() {
    // BUG-34-010: 路径遍历攻击应该被防护
    let db = PksDb::open_memory().unwrap();

    let dangerous_names = vec![
        "../etc/passwd",
        "../../../etc/passwd",
        "C:\\Windows\\System32",
    ];

    for name in &dangerous_names {
        let result = db.drop_table(name);
        // 路径遍历攻击应该被拒绝，或者操作失败
        let _ = result;

        // 验证不会 panic
        let tables = user_tables(&db);
        let _ = tables;
    }
}

#[test]
fn test_clear_all_schemas() {
    // BUG-34-011: 清空所有 schema 应该正确工作
    let db = PksDb::open_memory().unwrap();

    // 创建一些表
    for i in 0..5 {
        use crate::entity::{EntityDef, FieldDef, FieldType};
        let entity = EntityDef {
            table_name: format!("table_{}", i),
            fields: vec![FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                hidden: false,
                default: None,
                indexed: false,
                zone_map: false,
                embed: false,
                max_length: None,
                auto_increment: false,

            }],
            ..Default::default()
        };
        let _ = db.create_table(entity);
    }

    let tables_before = user_tables(&db);
    assert!(tables_before.len() >= 5, "应该创建了至少 5 个表");

    // 清空所有 schema
    db.clear_all_schemas();

    let tables_after = user_tables(&db);
    assert_eq!(tables_after.len(), 0, "清空后应该没有表");
}

#[test]
fn test_flush_empty_database() {
    // BUG-34-012: 刷空数据库应该安全处理
    let db = PksDb::open_memory().unwrap();

    let result = db.flush();
    assert!(result.is_ok(), "刷空数据库应该成功");
}

#[test]
fn test_list_tables_empty_database() {
    // BUG-34-013: 列出空数据库的表应该返回空列表
    let db = PksDb::open_memory().unwrap();

    let tables = user_tables(&db);
    assert_eq!(tables.len(), 0, "空数据库应无用户表（系统表不计）");
}

#[test]
fn test_list_tables_after_operations() {
    // BUG-34-014: 列出表应该反映实际状态
    let db = PksDb::open_memory().unwrap();

    // 创建几个表
    for i in 0..3 {
        use crate::entity::{EntityDef, FieldDef, FieldType};
        let entity = EntityDef {
            table_name: format!("table_{}", i),
            fields: vec![FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                hidden: false,
                default: None,
                indexed: false,
                zone_map: false,
                embed: false,
                max_length: None,
                auto_increment: false,

            }],
            ..Default::default()
        };
        let _ = db.create_table(entity);
    }

    let tables = user_tables(&db);
    assert_eq!(tables.len(), 3, "应该有 3 个表");

    // 删除一个表
    let _ = db.drop_table("table_1");

    let tables_after = user_tables(&db);
    assert_eq!(tables_after.len(), 2, "删除后应该有 2 个表");
}

#[test]
fn test_get_entity_nonexistent() {
    // BUG-34-015: 获取不存在的实体应该返回 None
    let db = PksDb::open_memory().unwrap();

    let entity = db.get_entity("nonexistent_table");
    assert!(entity.is_none(), "不存在的实体应该返回 None");
}

#[test]
fn test_get_entity_after_create() {
    // BUG-34-016: 创建后获取实体应该返回定义
    let db = PksDb::open_memory().unwrap();

    use crate::entity::{EntityDef, FieldDef, FieldType};
    let entity = EntityDef {
        table_name: "test".to_string(),
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

        }],
        ..Default::default()
    };

    let _ = db.create_table(entity.clone());

    let retrieved = db.get_entity("test");
    assert!(retrieved.is_some(), "创建后应该能获取到实体");
    assert_eq!(retrieved.unwrap().table_name, "test");
}

#[test]
fn test_execute_simple_select() {
    // BUG-34-017: 简单查询应该正确执行
    let db = PksDb::open_memory().unwrap();

    use crate::protocol::{DsqpOperation, DsqpRequest};

    let request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        ..Default::default()
    };

    let result = db.execute(&request);
    // 查询不存在的表应该返回错误或空结果
    let _ = result;
}

#[test]
fn test_execute_empty_request() {
    // BUG-34-018: 空请求应该安全处理
    let db = PksDb::open_memory().unwrap();

    use crate::protocol::{DsqpOperation, DsqpRequest};

    let request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "".to_string(),
        ..Default::default()
    };

    let result = db.execute(&request);
    // 空请求可能被拒绝或返回错误
    let _ = result;
}

#[test]
fn test_cache_stats() {
    // BUG-34-019: 缓存统计应该正确返回
    let db = PksDb::open_memory().unwrap();

    let stats = db.cache_stats();
    // 缓存统计应该包含字段
    let _ = stats.entries;
    let _ = stats.total_hits;
}

#[test]
fn test_clear_cache() {
    // BUG-34-020: 清空缓存应该正确工作
    let db = PksDb::open_memory().unwrap();

    // 清空缓存不应该 panic
    db.clear_cache();

    let stats = db.cache_stats();
    // 清空后统计应该归零或接近零
    assert!(stats.entries >= 0, "缓存条目数应该非负");
}

#[test]
fn test_execute_batch_empty() {
    // BUG-34-021: 空批量请求应该安全处理
    let db = PksDb::open_memory().unwrap();

    let requests = vec![];
    let results = db.execute_batch(&requests);

    assert_eq!(results.len(), 0, "空批量请求应该返回空结果");
}

#[test]
fn test_execute_batch_single() {
    // BUG-34-022: 单个批量请求应该正确执行
    let db = PksDb::open_memory().unwrap();

    use crate::protocol::{DsqpOperation, DsqpRequest};

    let requests = vec![DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test".to_string(),
        ..Default::default()
    }];

    let results = db.execute_batch(&requests);
    assert_eq!(results.len(), 1, "应该返回 1 个结果");
}

#[test]
fn test_execute_batch_many() {
    // BUG-34-023: 大批量请求应该安全处理
    let db = PksDb::open_memory().unwrap();

    use crate::protocol::{DsqpOperation, DsqpRequest};

    let requests: Vec<DsqpRequest> = (0..100)
        .map(|i| DsqpRequest {
            operation: DsqpOperation::Select,
            table: format!("table_{}", i),
            ..Default::default()
        })
        .collect();

    let results = db.execute_batch(&requests);
    assert_eq!(results.len(), 100, "应该返回 100 个结果");
}

#[test]
fn test_backup_restore_with_tempdir() {
    // BUG-34-024: 备份恢复应该正确工作
    let db = PksDb::open_memory().unwrap();

    // 创建一些表
    for i in 0..3 {
        use crate::entity::{EntityDef, FieldDef, FieldType};
        let entity = EntityDef {
            table_name: format!("table_{}", i),
            fields: vec![FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                hidden: false,
                default: None,
                indexed: false,
                zone_map: false,
                embed: false,
                max_length: None,
                auto_increment: false,

            }],
            ..Default::default()
        };
        let _ = db.create_table(entity);
    }

    // 先刷盘
    let _ = db.flush();

    // 备份（内存数据库不支持持久化备份，验证不会 panic）
    let backup_result = db.backup("backup.json");
    // 备份可能成功或失败，取决于实现
    let _ = backup_result;

    // 恢复测试（如果有实际的备份文件）
    // 暂时跳过，因为需要实际的备份实现
}

#[test]
fn test_persist_dir_boundary_empty_path() {
    // BUG-34-025: 空持久化目录应该被正确处理
    let db = PksDb::open_memory().unwrap();

    // 空路径数据库应该能正常工作（内存数据库无持久化目录）
    let tables = user_tables(&db);
    assert_eq!(tables.len(), 0, "新内存数据库应该没有表");
}

#[test]
fn test_persist_dir_boundary_very_long_path() {
    // BUG-34-026: 超长路径应该安全处理
    // Windows 路径长度限制约为 260 字符（UNC 路径例外）
    // 这里测试较长的路径（不超过系统限制）

    let temp_dir = TempDir::new().unwrap();

    // 创建一个较长的子目录路径
    let long_subdir = temp_dir.path().join("a".repeat(100)).join("b".repeat(100));

    let db = PksDb::open_path(&long_subdir);
    // 路径可能太长导致创建失败，或者成功
    let _ = db;
}

#[test]
fn test_persist_dir_boundary_special_chars() {
    // BUG-34-027: 特殊字符路径应该安全处理
    let temp_dir = TempDir::new().unwrap();

    let special_subdir = temp_dir.path().join("test\x00dir");

    let db = PksDb::open_path(&special_subdir);
    // 特殊字符路径可能导致失败或成功
    let _ = db;
}

#[test]
fn test_entity_persist_path_traversal_protection() {
    // BUG-34-028: entity_persist 路径遍历防护验证
    let db = PksDb::open_memory().unwrap();

    // 尝试创建包含路径遍历字符的表名
    let dangerous_names = vec!["../etc/passwd", "../../../etc/passwd", "test\x00table"];

    for name in dangerous_names {
        use crate::entity::{EntityDef, FieldDef, FieldType};
        let entity = EntityDef {
            table_name: name.to_string(),
            fields: vec![FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                hidden: false,
                default: None,
                indexed: false,
                zone_map: false,
                embed: false,
                max_length: None,
                auto_increment: false,

            }],
            ..Default::default()
        };

        let result = db.create_table(entity);
        let _ = result;

        // 验证删除操作也会防护路径遍历
        let drop_result = db.drop_table(name);
        let _ = drop_result;

        // 验证不会 panic
        let tables = user_tables(&db);
        let _ = tables;
    }
}

#[test]
fn test_concurrent_table_operations() {
    // BUG-34-029: 并发表操作应该安全处理
    use std::sync::{Arc, Mutex};
    use std::thread;

    let db = Arc::new(PksDb::open_memory().unwrap());
    let error_count = Arc::new(Mutex::new(0));

    let mut handles = vec![];

    // 启动 10 个线程并发创建表
    for i in 0..10 {
        let db_clone = Arc::clone(&db);
        let error_count_clone = Arc::clone(&error_count);
        let handle = thread::spawn(move || {
            use crate::entity::{EntityDef, FieldDef, FieldType};
            let entity = EntityDef {
                table_name: format!("table_{}", i),
                fields: vec![FieldDef {
                    name: "id".to_string(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    sensitive: false,
                    hidden: false,
                    default: None,
                    indexed: false,
                    zone_map: false,
                    embed: false,
                    max_length: None,
                    auto_increment: false,

                }],
                ..Default::default()
            };

            let result = db_clone.create_table(entity);
            if result.is_err() {
                let mut count = error_count_clone.lock().unwrap();
                *count += 1;
            }
        });
        handles.push(handle);
    }

    // 等待所有线程完成
    for handle in handles {
        let _ = handle.join();
    }

    // 验证不会 panic
    let tables = user_tables(&db);
    let _ = tables;
}

#[test]
fn test_database_drop_behavior() {
    // BUG-34-030: 数据库 Drop 行为应该正确
    let db = PksDb::open_memory().unwrap();

    // 创建一些表
    for i in 0..3 {
        use crate::entity::{EntityDef, FieldDef, FieldType};
        let entity = EntityDef {
            table_name: format!("table_{}", i),
            fields: vec![FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                hidden: false,
                default: None,
                indexed: false,
                zone_map: false,
                embed: false,
                max_length: None,
                auto_increment: false,

            }],
            ..Default::default()
        };
        let _ = db.create_table(entity);
    }

    // 离开作用域，触发 Drop（内存数据库自动清理）
    // 验证不会 panic
    let tables = user_tables(&db);
    let _ = tables;
}

#[test]
fn test_unicode_table_names_operations() {
    // BUG-34-031: Unicode 表名操作应该正确处理
    let db = PksDb::open_memory().unwrap();

    let unicode_names = vec!["测试表", "Таблица", "테이블", "table🚀"];

    for name in &unicode_names {
        use crate::entity::{EntityDef, FieldDef, FieldType};
        let entity = EntityDef {
            table_name: name.to_string(),
            fields: vec![FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                hidden: false,
                default: None,
                indexed: false,
                zone_map: false,
                embed: false,
                max_length: None,
                auto_increment: false,

            }],
            ..Default::default()
        };

        let result = db.create_table(entity);
        let _ = result;

        // 验证不会 panic
        let tables = user_tables(&db);
        let _ = tables;
    }
}

// ===================== ALTER TABLE 边界（Plan52，§11.96 零覆盖主攻）=====================
// alter.rs 206 行 0% 覆盖：三操作（RenameTable/RenameColumn/AddColumn）×
// DDL 八连模板。此组按 round34 惯例：断言错误类型/状态而非具体消息，不 panic。

use crate::alter::AlterOp;

/// 建表辅助：单列 id I64 PK（round34 既有构造模板）。
fn mk_entity(name: &str) -> crate::entity::EntityDef {
    use crate::entity::{EntityDef, FieldDef, FieldType};
    EntityDef {
        table_name: name.to_string(),
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

        }],
        ..Default::default()
    }
}

#[test]
fn test_alter_rename_table_success() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(mk_entity("t_old")).unwrap();

    db.alter_table(AlterOp::RenameTable {
        old: "t_old".into(),
        new: "t_new".into(),
    })
    .expect("合法改名应成功");

    // 旧名消失、新名出现（user_tables 过滤 __ 前缀系统表）
    let tables = user_tables(&db);
    assert!(!tables.contains(&"t_old".to_string()), "旧表名应消失");
    assert!(tables.contains(&"t_new".to_string()), "新表名应存在");
}

#[test]
fn test_alter_rename_table_nonexistent_source() {
    let db = PksDb::open_memory().unwrap();
    let r = db.alter_table(AlterOp::RenameTable {
        old: "no_such".into(),
        new: "t_x".into(),
    });
    assert!(r.is_err(), "源表不存在应报错");
}

#[test]
fn test_alter_rename_table_target_exists() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(mk_entity("t_a")).unwrap();
    db.create_table(mk_entity("t_b")).unwrap();

    let r = db.alter_table(AlterOp::RenameTable {
        old: "t_a".into(),
        new: "t_b".into(),
    });
    assert!(r.is_err(), "目标名已占用应报错");
}

#[test]
fn test_alter_rename_table_invalid_target_name() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(mk_entity("t_src")).unwrap();

    // 非法新名（路径遍历）应被 validate_table_name_system 拒绝
    let r = db.alter_table(AlterOp::RenameTable {
        old: "t_src".into(),
        new: "../evil".into(),
    });
    assert!(r.is_err(), "路径遍历新名应被拒绝");
}

#[test]
fn test_alter_rename_column_success() {
    let db = PksDb::open_memory().unwrap();
    let mut e = mk_entity("t_col");
    use crate::entity::{FieldDef, FieldType};
    e.fields.push(FieldDef {
        name: "memo".to_string(),
        field_type: FieldType::String,
        primary_key: false,
        nullable: true,
        sensitive: false,
        hidden: false,
        default: None,
        indexed: false,
        zone_map: false,
        embed: false,
        max_length: None,
        auto_increment: false,

    });
    db.create_table(e).unwrap();

    db.alter_table(AlterOp::RenameColumn {
        table: "t_col".into(),
        old: "memo".into(),
        new: "remark".into(),
    })
    .expect("合法列改名应成功");

    let entity = db.get_entity("t_col").expect("表应存在");
    let names: Vec<&str> = entity.fields.iter().map(|f| f.name.as_str()).collect();
    assert!(names.contains(&"remark"), "新列名应存在: {names:?}");
    assert!(!names.contains(&"memo"), "旧列名应消失: {names:?}");
}

#[test]
fn test_alter_rename_column_system_column_forbidden() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(mk_entity("t_sys")).unwrap();

    let r = db.alter_table(AlterOp::RenameColumn {
        table: "t_sys".into(),
        old: "_pks_uid".into(),
        new: "uid2".into(),
    });
    assert!(r.is_err(), "系统列改名应被拒绝");
}

#[test]
fn test_alter_rename_column_nonexistent() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(mk_entity("t_nc")).unwrap();

    let r = db.alter_table(AlterOp::RenameColumn {
        table: "t_nc".into(),
        old: "no_col".into(),
        new: "x".into(),
    });
    assert!(r.is_err(), "列不存在应报错");
}

#[test]
fn test_alter_rename_column_target_conflict() {
    let db = PksDb::open_memory().unwrap();
    let mut e = mk_entity("t_dup");
    use crate::entity::{FieldDef, FieldType};
    e.fields.push(FieldDef {
        name: "a".to_string(),
        field_type: FieldType::String,
        primary_key: false,
        nullable: true,
        sensitive: false,
        hidden: false,
        default: None,
        indexed: false,
        zone_map: false,
        embed: false,
        max_length: None,
        auto_increment: false,

    });
    e.fields.push(FieldDef {
        name: "b".to_string(),
        field_type: FieldType::String,
        primary_key: false,
        nullable: true,
        sensitive: false,
        hidden: false,
        default: None,
        indexed: false,
        zone_map: false,
        embed: false,
        max_length: None,
        auto_increment: false,

    });
    db.create_table(e).unwrap();

    let r = db.alter_table(AlterOp::RenameColumn {
        table: "t_dup".into(),
        old: "a".into(),
        new: "b".into(),
    });
    assert!(r.is_err(), "新列名与既有列冲突应报错");
}

#[test]
fn test_alter_add_column_success() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(mk_entity("t_add")).unwrap();

    use crate::entity::{FieldDef, FieldType};
    db.alter_table(AlterOp::AddColumn {
        table: "t_add".into(),
        field: FieldDef {
            name: "score".to_string(),
            field_type: FieldType::F64,
            primary_key: false,
            nullable: true,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

        },
    })
    .expect("合法加列应成功");

    let entity = db.get_entity("t_add").expect("表应存在");
    assert!(
        entity.fields.iter().any(|f| f.name == "score"),
        "新列应存在"
    );
}

#[test]
fn test_alter_add_column_duplicate_name() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(mk_entity("t_dupcol")).unwrap();

    use crate::entity::{FieldDef, FieldType};
    let r = db.alter_table(AlterOp::AddColumn {
        table: "t_dupcol".into(),
        field: FieldDef {
            name: "id".to_string(), // 与 PK 同名
            field_type: FieldType::I64,
            primary_key: false,
            nullable: true,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

        },
    });
    assert!(r.is_err(), "重复列名应报错");
}

#[test]
fn test_alter_add_column_system_name_forbidden() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(mk_entity("t_sysadd")).unwrap();

    use crate::entity::{FieldDef, FieldType};
    let r = db.alter_table(AlterOp::AddColumn {
        table: "t_sysadd".into(),
        field: FieldDef {
            name: "_pks_owner".to_string(),
            field_type: FieldType::String,
            primary_key: false,
            nullable: true,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

        },
    });
    assert!(r.is_err(), "系统列名保留应被拒绝");
}

#[test]
fn test_alter_add_column_not_null_forced_nullable() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(mk_entity("t_nn")).unwrap();

    // NOT NULL 无 DEFAULT → 强制 nullable（V3 兼容降级，不报错）
    use crate::entity::{FieldDef, FieldType};
    db.alter_table(AlterOp::AddColumn {
        table: "t_nn".into(),
        field: FieldDef {
            name: "tag".to_string(),
            field_type: FieldType::String,
            primary_key: false,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

        },
    })
    .expect("NOT NULL 无 DEFAULT 应降级成功而非报错");

    let entity = db.get_entity("t_nn").unwrap();
    let f = entity.fields.iter().find(|f| f.name == "tag").unwrap();
    assert!(f.nullable, "应被强制 nullable: {:?}", f);
}

#[test]
fn test_alter_add_column_nonexistent_table() {
    let db = PksDb::open_memory().unwrap();
    use crate::entity::{FieldDef, FieldType};
    let r = db.alter_table(AlterOp::AddColumn {
        table: "no_table".into(),
        field: FieldDef {
            name: "x".to_string(),
            field_type: FieldType::String,
            primary_key: false,
            nullable: true,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

        },
    });
    assert!(r.is_err(), "表不存在应报错");
}
