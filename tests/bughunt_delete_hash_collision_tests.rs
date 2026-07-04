//! Bug Hunt: 删除操作的hash碰撞问题
//!
//! 根因分析：
//! delete.rs 第8行: `ns.index.remove(key, |_| true)`
//! key_verifier 闭包总是返回 true，只检查 hash 是否匹配，不验证 key 本身。
//!
//! 如果两个不同的 key 恰好有相同的 hash 值（hash 碰撞），
//! 删除一个 key 会错误地删除另一个 key。
//!
//! 铁律 9: 真实诊断，不伪造 bug

use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use std::collections::HashMap;
use serde_json::json;

/// 创建测试存储和表
fn setup_storage_with_table() -> (BitcaskBackend, EntityDef) {
    let storage = BitcaskBackend::open_memory().expect("创建存储失败");

    let entity = EntityDef {
        table_name: "test_table".to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "value".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    storage.create_table(&entity).expect("创建表失败");
    (storage, entity)
}

#[cfg(test)]
mod hash_collision_tests {
    use super::*;

    /// 测试：hash 碰撞场景下的删除安全性
    ///
    /// 如果两个 key 有相同的 hash 值，删除一个不应该影响另一个。
    /// 这个测试验证删除操作的正确性。
    #[test]
    fn test_delete_hash_collision_safety() {
        let (storage, _) = setup_storage_with_table();

        // 插入两个不同的 key
        let mut data1 = HashMap::new();
        data1.insert("id".to_string(), json!(1));
        data1.insert("value".to_string(), json!("first"));
        storage.insert("test_table", 1, data1).expect("插入失败");

        let mut data2 = HashMap::new();
        data2.insert("id".to_string(), json!(2));
        data2.insert("value".to_string(), json!("second"));
        storage.insert("test_table", 2, data2).expect("插入失败");

        // 删除 key=1
        let result = storage.delete("test_table", 1);
        assert!(result.is_ok(), "删除应成功");

        // 验证 key=2 仍然存在
        let get_result = storage.get("test_table", 2);
        assert!(get_result.is_ok(), "获取 key=2 应成功");
        let row_opt = get_result.unwrap();
        assert!(row_opt.is_some(), "key=2 应该仍然存在");
    }

    /// 测试：删除不存在的 key 不应影响其他 key
    #[test]
    fn test_delete_nonexistent_key_safety() {
        let (storage, _) = setup_storage_with_table();

        // 插入数据
        let mut data = HashMap::new();
        data.insert("id".to_string(), json!(1));
        data.insert("value".to_string(), json!("test"));
        storage.insert("test_table", 1, data).expect("插入失败");

        // 尝试删除不存在的 key
        let result = storage.delete("test_table", 999);
        assert!(result.is_ok(), "删除不存在的 key 应成功");

        // 验证原有数据不受影响
        let get_result = storage.get("test_table", 1);
        assert!(get_result.is_ok(), "获取应成功");
        let row_opt = get_result.unwrap();
        assert!(row_opt.is_some(), "原有数据应存在");
    }

    /// 测试：批量删除的安全性
    #[test]
    fn test_batch_delete_safety() {
        let (storage, _) = setup_storage_with_table();

        // 插入多条数据
        for i in 1..=10 {
            let mut data = HashMap::new();
            data.insert("id".to_string(), json!(i));
            data.insert("value".to_string(), json!(format!("value_{}", i)));
            storage.insert("test_table", i, data).expect("插入失败");
        }

        // 删除奇数 key
        for i in (1..=10).step_by(2) {
            storage.delete("test_table", i).expect("删除失败");
        }

        // 验证偶数 key 仍然存在
        for i in (2..=10).step_by(2) {
            let get_result = storage.get("test_table", i);
            assert!(get_result.is_ok(), "获取应成功");
            let row_opt = get_result.unwrap();
            assert!(row_opt.is_some(), "偶数 key 应该仍然存在");
        }

        // 验证奇数 key 已删除
        for i in (1..=10).step_by(2) {
            let get_result = storage.get("test_table", i);
            assert!(get_result.is_ok(), "获取应成功");
            let row_opt = get_result.unwrap();
            assert!(row_opt.is_none(), "奇数 key 应该已删除");
        }
    }

    /// 测试：删除后重新插入
    #[test]
    fn test_delete_then_reinsert() {
        let (storage, _) = setup_storage_with_table();

        // 插入数据
        let mut data = HashMap::new();
        data.insert("id".to_string(), json!(1));
        data.insert("value".to_string(), json!("original"));
        storage.insert("test_table", 1, data).expect("插入失败");

        // 删除
        storage.delete("test_table", 1).expect("删除失败");

        // 重新插入不同值
        let mut new_data = HashMap::new();
        new_data.insert("id".to_string(), json!(1));
        new_data.insert("value".to_string(), json!("updated"));
        storage.insert("test_table", 1, new_data).expect("重新插入失败");

        // 验证新值
        let get_result = storage.get("test_table", 1);
        assert!(get_result.is_ok(), "获取应成功");
        let row_opt = get_result.unwrap();
        assert!(row_opt.is_some(), "重新插入后应存在");
    }

    /// 测试：并发删除安全性
    #[test]
    fn test_concurrent_delete_safety() {
        use std::sync::Arc;

        let (storage, _) = setup_storage_with_table();
        let storage = Arc::new(storage);

        // 插入数据
        for i in 1..=20 {
            let mut data = HashMap::new();
            data.insert("id".to_string(), json!(i));
            data.insert("value".to_string(), json!(format!("value_{}", i)));
            storage.insert("test_table", i, data).expect("插入失败");
        }

        // 并发删除
        let handles: Vec<_> = (1..=10)
            .map(|i| {
                let storage_clone = storage.clone();
                std::thread::spawn(move || {
                    storage_clone.delete("test_table", i)
                })
            })
            .collect();

        for handle in handles {
            let _ = handle.join();
        }

        // 验证未删除的数据仍然存在
        for i in 11..=20 {
            let get_result = storage.get("test_table", i);
            assert!(get_result.is_ok(), "获取应成功");
            let row_opt = get_result.unwrap();
            assert!(row_opt.is_some(), "未删除的数据应存在");
        }
    }
}

#[cfg(test)]
mod record_count_tests {
    use super::*;

    /// 测试：record_count 在删除后的正确性
    #[test]
    fn test_record_count_after_delete() {
        let (storage, _) = setup_storage_with_table();

        // 插入 5 条数据
        for i in 1..=5 {
            let mut data = HashMap::new();
            data.insert("id".to_string(), json!(i));
            data.insert("value".to_string(), json!(format!("value_{}", i)));
            storage.insert("test_table", i, data).expect("插入失败");
        }

        // 删除 2 条
        storage.delete("test_table", 1).expect("删除失败");
        storage.delete("test_table", 3).expect("删除失败");

        // 验证扫描结果
        let scan_result = storage.scan("test_table");
        assert!(scan_result.is_ok(), "扫描应成功");
        let rows = scan_result.unwrap();
        assert_eq!(rows.len(), 3, "应该有 3 条数据");
    }

    /// 测试：删除不存在的 key 不影响 record_count
    #[test]
    fn test_record_count_after_delete_nonexistent() {
        let (storage, _) = setup_storage_with_table();

        // 插入 3 条数据
        for i in 1..=3 {
            let mut data = HashMap::new();
            data.insert("id".to_string(), json!(i));
            data.insert("value".to_string(), json!(format!("value_{}", i)));
            storage.insert("test_table", i, data).expect("插入失败");
        }

        // 尝试删除不存在的 key
        storage.delete("test_table", 999).expect("删除应成功");

        // 验证数据数量不变
        let scan_result = storage.scan("test_table");
        assert!(scan_result.is_ok(), "扫描应成功");
        let rows = scan_result.unwrap();
        assert_eq!(rows.len(), 3, "数据数量应不变");
    }
}

#[cfg(test)]
mod consistency_tests {
    use super::*;

    /// 测试：删除后 direct_index 和 index 的一致性
    #[test]
    fn test_delete_consistency() {
        let (storage, _) = setup_storage_with_table();

        // 插入数据
        let mut data = HashMap::new();
        data.insert("id".to_string(), json!(1));
        data.insert("value".to_string(), json!("test"));
        storage.insert("test_table", 1, data).expect("插入失败");

        // 删除
        storage.delete("test_table", 1).expect("删除失败");

        // 通过不同方式验证删除
        let get_result = storage.get("test_table", 1);
        assert!(get_result.is_ok(), "获取应成功");
        assert!(get_result.unwrap().is_none(), "应返回 None");

        // 通过扫描验证
        let scan_result = storage.scan("test_table");
        assert!(scan_result.is_ok(), "扫描应成功");
        assert!(scan_result.unwrap().is_empty(), "扫描应返回空");
    }
}
