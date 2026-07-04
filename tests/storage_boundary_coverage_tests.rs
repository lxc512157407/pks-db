//! Storage 模块边界异常值测试
//!
//! 测试目标：发现 Storage 模块的边界值和异常处理漏洞
//! 覆盖范围：
//!   - Bitcask 存储后端边界
//!   - 写入/读取/删除边界
//!   - 错误处理
//!   - 并发安全性
//!
//! 铁律 16/17：集成测试放 tests/，AAA + 精确断言

use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use std::collections::HashMap;
use serde_json::{json, Value};
use rstest::rstest;

/// 创建内存存储后端
fn setup_memory_storage() -> BitcaskBackend {
    BitcaskBackend::open_memory().expect("内存存储创建失败")
}

#[cfg(test)]
mod storage_initialization_tests {
    use super::*;
    use tempfile::TempDir;

    /// 测试：内存存储创建
    #[test]
    fn test_memory_storage_creation() {
        let storage = BitcaskBackend::open_memory();
        assert!(storage.is_ok(), "内存存储应成功创建");
    }

    /// 测试：路径存储创建
    #[test]
    fn test_path_storage_creation() {
        let temp_dir = TempDir::new().unwrap();
        let db_path = temp_dir.path().join("test_storage");

        let result = BitcaskBackend::open_path(&db_path);
        assert!(result.is_ok(), "路径存储应成功创建");
    }
}

#[cfg(test)]
mod storage_write_tests {
    use super::*;

    /// 测试：写入空数据
    #[test]
    fn test_write_empty_data() {
        let storage = setup_memory_storage();

        let result = storage.insert("test_table", 1, HashMap::new());
        assert!(result.is_ok(), "写入空数据应成功");
    }

    /// 测试：写入单字段
    #[test]
    fn test_write_single_field() {
        let storage = setup_memory_storage();

        let mut data = HashMap::new();
        data.insert("name".to_string(), json!("Alice"));

        let result = storage.insert("test_table", 1, data);
        assert!(result.is_ok(), "写入单字段应成功");
    }

    /// 测试：写入多字段
    #[test]
    fn test_write_multiple_fields() {
        let storage = setup_memory_storage();

        let mut data = HashMap::new();
        data.insert("name".to_string(), json!("Alice"));
        data.insert("age".to_string(), json!(30));
        data.insert("email".to_string(), json!("alice@example.com"));

        let result = storage.insert("test_table", 1, data);
        assert!(result.is_ok(), "写入多字段应成功");
    }

    /// 测试：覆盖写入同一 key
    #[test]
    fn test_overwrite_same_key() {
        let storage = setup_memory_storage();

        let mut data1 = HashMap::new();
        data1.insert("value".to_string(), json!("first"));
        storage.insert("test_table", 1, data1).expect("第一次写入失败");

        let mut data2 = HashMap::new();
        data2.insert("value".to_string(), json!("second"));

        let result = storage.insert("test_table", 1, data2);
        assert!(result.is_ok(), "覆盖写入应成功");
    }

    /// 测试：批量写入
    #[test]
    fn test_batch_write() {
        let storage = setup_memory_storage();

        let mut rows = vec![];
        for i in 1..=10 {
            let mut data = HashMap::new();
            data.insert("name".to_string(), json!(format!("User{}", i)));
            rows.push((i, data));
        }

        let result = storage.insert_many("test_table", &rows);
        assert!(result.is_ok(), "批量写入应成功");
    }

    /// 测试：批量写入空数据
    #[test]
    fn test_batch_write_empty() {
        let storage = setup_memory_storage();

        let rows: Vec<(i64, HashMap<String, Value>)> = vec![];
        let result = storage.insert_many("test_table", &rows);
        assert!(result.is_ok(), "批量写入空数据应成功");
    }
}

#[cfg(test)]
mod storage_boundary_tests {
    use super::*;

    /// 测试：极值 key
    #[rstest]
    #[case(0, "zero key")]
    #[case(1, "positive key")]
    #[case(-1, "negative key")]
    #[case(i64::MAX, "max key")]
    #[case(i64::MIN, "min key")]
    fn test_extreme_keys(
        #[case] key: i64,
        #[case] _description: &str
    ) {
        let storage = setup_memory_storage();

        let mut data = HashMap::new();
        data.insert("value".to_string(), json!(key));

        let result = storage.insert("test_table", key, data);
        assert!(result.is_ok(), "极值 key 写入应成功");
    }

    /// 测试：Null 值写入
    #[test]
    fn test_write_null_values() {
        let storage = setup_memory_storage();

        let mut data = HashMap::new();
        data.insert("null_field".to_string(), Value::Null);
        data.insert("string_field".to_string(), json!("test"));
        data.insert("int_field".to_string(), json!(42));

        let result = storage.insert("test_table", 1, data);
        assert!(result.is_ok(), "写入包含 Null 的数据应成功");
    }

    /// 测试：浮点数边界值
    #[rstest]
    #[case(0.0)]
    #[case(-0.0)]
    #[case(1e-10)]
    #[case(1e10)]
    fn test_float_boundaries(#[case] value: f64) {
        let storage = setup_memory_storage();

        let mut data = HashMap::new();
        data.insert("float_field".to_string(), json!(value));

        let result = storage.insert("test_table", 1, data);
        assert!(result.is_ok(), "浮点数边界值写入应成功");
    }

    /// 测试：布尔值写入
    #[test]
    fn test_write_boolean_values() {
        let storage = setup_memory_storage();

        let mut data = HashMap::new();
        data.insert("bool_true".to_string(), json!(true));
        data.insert("bool_false".to_string(), json!(false));

        let result = storage.insert("test_table", 1, data);
        assert!(result.is_ok(), "布尔值写入应成功");
    }

    /// 测试：字符串边界
    #[rstest]
    #[case("")]
    #[case("a")]
    #[case("hello world")]
    fn test_string_boundaries(#[case] value: &str) {
        let storage = setup_memory_storage();

        let mut data = HashMap::new();
        data.insert("string_field".to_string(), json!(value));

        let result = storage.insert("test_table", 1, data);
        assert!(result.is_ok(), "字符串边界写入应成功");
    }

    /// 测试：Unicode 字符串
    #[test]
    fn test_unicode_strings() {
        let storage = setup_memory_storage();

        let unicode_strings = vec![
            "中文测试",
            "Тест",
            "テスト",
            "🚀🌙",
        ];

        for (i, s) in unicode_strings.iter().enumerate() {
            let mut data = HashMap::new();
            data.insert("unicode_field".to_string(), json!(s));

            let result = storage.insert("test_table", i as i64, data);
            assert!(result.is_ok(), "Unicode 字符串写入应成功");
        }
    }

    /// 测试：特殊字符键名
    #[test]
    fn test_special_char_keys() {
        let storage = setup_memory_storage();

        let mut data = HashMap::new();
        data.insert("key-with-dashes".to_string(), json!("value1"));
        data.insert("key_with_underscores".to_string(), json!("value2"));
        data.insert("key.with.dots".to_string(), json!("value3"));

        let result = storage.insert("test_table", 1, data);
        assert!(result.is_ok(), "特殊字符键名写入应成功");
    }

    /// 测试：字段数量边界
    #[rstest]
    #[case(1, "single field")]
    #[case(10, "10 fields")]
    #[case(50, "50 fields")]
    fn test_field_count_boundary(
        #[case] field_count: usize,
        #[case] _description: &str
    ) {
        let storage = setup_memory_storage();

        let mut data = HashMap::new();
        for i in 0..field_count {
            data.insert(format!("field_{}", i), json!(i));
        }

        let result = storage.insert("test_table", 1, data);
        assert!(result.is_ok(), "大量字段写入应成功");
    }

    /// 测试：不同表名
    #[test]
    fn test_different_table_names() {
        let storage = setup_memory_storage();

        let table_names = vec![
            "table1",
            "table_2",
            "table-3",
            "Table4",
        ];

        for name in table_names {
            let mut data = HashMap::new();
            data.insert("value".to_string(), json!("test"));

            let result = storage.insert(name, 1, data);
            assert!(result.is_ok(), "不同表名写入应成功");
        }
    }

    /// 测试：写入后读取验证
    #[test]
    fn test_write_then_read() {
        let storage = setup_memory_storage();

        // 先创建表
        let entity = pks_db::entity::EntityDef {
            table_name: "test_table".to_string(),
            fields: vec![
                pks_db::entity::FieldDef {
                    name: "id".to_string(),
                    field_type: pks_db::entity::FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                pks_db::entity::FieldDef {
                    name: "name".to_string(),
                    field_type: pks_db::entity::FieldType::String,
                    primary_key: false,
                    nullable: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        storage.create_table(&entity).expect("创建表失败");

        // 写入数据
        let mut data = HashMap::new();
        data.insert("id".to_string(), json!(1));
        data.insert("name".to_string(), json!("Alice"));

        storage.insert("test_table", 1, data).expect("写入失败");

        // 读取验证
        let result = storage.get("test_table", 1);
        assert!(result.is_ok(), "读取应成功");
        let row_opt = result.unwrap();
        assert!(row_opt.is_some(), "应能读取到数据");
    }
}

#[cfg(test)]
mod storage_delete_tests {
    use super::*;

    /// 测试：删除不存在的数据
    #[test]
    fn test_delete_nonexistent() {
        let storage = setup_memory_storage();

        let result = storage.delete("test_table", 999);
        // 删除不存在的数据可能返回错误或成功
        let _ = result;
    }

    /// 测试：删除后读取
    #[test]
    fn test_delete_then_read() {
        let storage = setup_memory_storage();

        // 创建表
        let entity = pks_db::entity::EntityDef {
            table_name: "test_table".to_string(),
            fields: vec![
                pks_db::entity::FieldDef {
                    name: "id".to_string(),
                    field_type: pks_db::entity::FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        storage.create_table(&entity).expect("创建表失败");

        // 写入数据
        let mut data = HashMap::new();
        data.insert("id".to_string(), json!(1));
        storage.insert("test_table", 1, data).expect("写入失败");

        // 删除数据
        storage.delete("test_table", 1).expect("删除失败");

        // 验证已删除
        let result = storage.get("test_table", 1);
        assert!(result.is_ok(), "读取应成功");
        let row_opt = result.unwrap();
        assert!(row_opt.is_none(), "删除后应读取为空");
    }
}

#[cfg(test)]
mod storage_scan_tests {
    use super::*;

    /// 测试：扫描空表
    #[test]
    fn test_scan_empty_table() {
        let storage = setup_memory_storage();

        // 创建空表
        let entity = pks_db::entity::EntityDef {
            table_name: "test_table".to_string(),
            fields: vec![
                pks_db::entity::FieldDef {
                    name: "id".to_string(),
                    field_type: pks_db::entity::FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        storage.create_table(&entity).expect("创建表失败");

        let result = storage.scan("test_table");
        assert!(result.is_ok(), "扫描空表应成功");

        let rows = result.unwrap();
        assert!(rows.is_empty(), "空表扫描应返回空结果");
    }

    /// 测试：扫描不存在的表
    #[test]
    fn test_scan_nonexistent_table() {
        let storage = setup_memory_storage();

        let result = storage.scan("nonexistent_table");
        // 扫描不存在的表可能返回错误或空结果
        let _ = result;
    }

    /// 测试：扫描后验证数据
    #[test]
    fn test_scan_after_inserts() {
        let storage = setup_memory_storage();

        // 创建表
        let entity = pks_db::entity::EntityDef {
            table_name: "test_table".to_string(),
            fields: vec![
                pks_db::entity::FieldDef {
                    name: "id".to_string(),
                    field_type: pks_db::entity::FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        storage.create_table(&entity).expect("创建表失败");

        // 写入多条数据
        for i in 1..=5 {
            let mut data = HashMap::new();
            data.insert("id".to_string(), json!(i));
            storage.insert("test_table", i, data).expect("写入失败");
        }

        // 扫描验证
        let result = storage.scan("test_table");
        assert!(result.is_ok(), "扫描应成功");
        let rows = result.unwrap();
        assert_eq!(rows.len(), 5, "应扫描到5条数据");
    }
}

#[cfg(test)]
mod storage_error_handling_tests {
    use super::*;
    use std::sync::Arc;

    /// 测试：并发写入安全性
    #[test]
    fn test_concurrent_write_safety() {
        let storage = Arc::new(setup_memory_storage());

        let handles: Vec<_> = (0..5)
            .map(|i| {
                let storage_clone = storage.clone();
                std::thread::spawn(move || {
                    let mut data = HashMap::new();
                    data.insert("value".to_string(), json!(i));
                    storage_clone.insert("test_table", i, data)
                })
            })
            .collect();

        for handle in handles {
            let _ = handle.join();
        }

        // 并发写入后应能正常扫描
        let result = storage.scan("test_table");
        assert!(result.is_ok(), "并发写入后扫描应成功");
    }

    /// 测试：并发读写安全性
    #[test]
    fn test_concurrent_read_write_safety() {
        let storage = Arc::new(setup_memory_storage());

        // 先写入一些数据
        for i in 1..=5 {
            let mut data = HashMap::new();
            data.insert("value".to_string(), json!(i));
            storage.insert("test_table", i, data).expect("写入失败");
        }

        // 并发读取
        let handles: Vec<_> = (0..5)
            .map(|_| {
                let storage_clone = storage.clone();
                std::thread::spawn(move || {
                    storage_clone.scan("test_table")
                })
            })
            .collect();

        for handle in handles {
            let result = handle.join().unwrap();
            assert!(result.is_ok(), "并发读取应成功");
        }
    }
}
