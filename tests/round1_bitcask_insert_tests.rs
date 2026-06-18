// 第1轮基础功能测试 - Bitcask 存储引擎插入操作
//
// 测试覆盖范围：
// - 基本插入功能
// - 批量插入操作
// - 命名空间管理
// - 数据持久化

use pks_db::storage::bitcask::engine::PksEngine;
use std::sync::Arc;

#[cfg(test)]
mod bitcask_insert_round1_tests {
    use super::*;

    /// 测试1.1：基本插入功能 - 验证单条数据插入
    #[test]
    fn test_basic_insert() {
        let engine = PksEngine::open_memory().unwrap();

        let namespace = "test_ns";
        engine.create_namespace(namespace).unwrap();

        let key = b"user_123";
        let value = b"{\"name\":\"Alice\",\"age\":30}";

        let offset = engine.insert(namespace, key, value).unwrap();

        assert!(offset > 0, "插入应该返回有效的偏移量");

        // 验证数据可以被读取
        let retrieved = engine.get(namespace, key).unwrap();
        assert_eq!(
            retrieved,
            Some(value.to_vec()),
            "读取的数据应该与插入的数据匹配"
        );
    }

    /// 测试1.2：批量插入功能 - 验证多条数据批量插入
    #[test]
    fn test_batch_insert() {
        let engine = PksEngine::open_memory().unwrap();

        let namespace = "batch_ns";
        engine.create_namespace(namespace).unwrap();

        let pairs = vec![
            (b"key_1".to_vec(), b"value_1".to_vec()),
            (b"key_2".to_vec(), b"value_2".to_vec()),
            (b"key_3".to_vec(), b"value_3".to_vec()),
        ];

        let offsets = engine.insert_many(namespace, &pairs).unwrap();

        assert_eq!(offsets.len(), 3, "应该返回3个偏移量");
        assert!(
            offsets.iter().all(|&offset| offset > 0),
            "所有偏移量应该有效"
        );

        // 验证所有数据都可以被读取
        for (key, expected_value) in &pairs {
            let retrieved = engine.get(namespace, key).unwrap();
            assert_eq!(
                retrieved,
                Some(expected_value.clone()),
                "批量插入的数据应该可以读取"
            );
        }
    }

    /// 测试1.3：数据覆盖功能 - 验证相同key的覆盖插入
    #[test]
    fn test_data_override() {
        let engine = PksEngine::open_memory().unwrap();

        let namespace = "override_ns";
        engine.create_namespace(namespace).unwrap();

        let key = b"duplicate_key";
        let first_value = b"first_version";
        let second_value = b"second_version";

        // 第一次插入
        let first_offset = engine.insert(namespace, key, first_value).unwrap();
        let first_retrieved = engine.get(namespace, key).unwrap();
        assert_eq!(first_retrieved, Some(first_value.to_vec()));

        // 第二次插入（覆盖）
        let second_offset = engine.insert(namespace, key, second_value).unwrap();
        let second_retrieved = engine.get(namespace, key).unwrap();
        assert_eq!(
            second_retrieved,
            Some(second_value.to_vec()),
            "应该获取到最新版本"
        );

        assert_ne!(first_offset, second_offset, "覆盖操作应该产生新的偏移量");
    }

    /// 测试1.4：多命名空间插入 - 验证不同命名空间的隔离性
    #[test]
    fn test_multiple_namespaces() {
        let engine = PksEngine::open_memory().unwrap();

        let ns1 = "namespace_1";
        let ns2 = "namespace_2";
        engine.create_namespace(ns1).unwrap();
        engine.create_namespace(ns2).unwrap();

        let same_key = b"shared_key";
        let value1 = b"ns1_value";
        let value2 = b"ns2_value";

        // 在不同命名空间插入相同key
        engine.insert(ns1, same_key, value1).unwrap();
        engine.insert(ns2, same_key, value2).unwrap();

        let retrieved1 = engine.get(ns1, same_key).unwrap();
        let retrieved2 = engine.get(ns2, same_key).unwrap();

        assert_eq!(retrieved1, Some(value1.to_vec()), "命名空间1的数据应该独立");
        assert_eq!(retrieved2, Some(value2.to_vec()), "命名空间2的数据应该独立");
    }

    /// 测试1.5：大数据插入 - 验证大value的处理
    #[test]
    fn test_large_value_insert() {
        let engine = PksEngine::open_memory().unwrap();

        let namespace = "large_data_ns";
        engine.create_namespace(namespace).unwrap();

        let key = b"large_key";
        let large_value = vec![0u8; 1024 * 1024]; // 1MB 数据（减小数据量避免测试时间过长）

        let offset = engine.insert(namespace, key, &large_value).unwrap();

        assert!(offset > 0, "大数据插入应该成功");

        let retrieved = engine.get(namespace, key).unwrap();
        assert_eq!(retrieved, Some(large_value), "大数据应该完整读取");
    }

    /// 测试1.6：空数据插入 - 验证空value的处理
    #[test]
    fn test_empty_value_insert() {
        let engine = PksEngine::open_memory().unwrap();

        let namespace = "empty_ns";
        engine.create_namespace(namespace).unwrap();

        let key = b"empty_key";
        let empty_value = b"";

        let offset = engine.insert(namespace, key, empty_value).unwrap();

        assert!(offset > 0, "空值插入应该成功");

        let retrieved = engine.get(namespace, key).unwrap();
        assert_eq!(retrieved, Some(empty_value.to_vec()), "空值应该正确存储");
    }

    /// 测试1.7：二进制数据插入 - 验证二进制数据的正确存储
    #[test]
    fn test_binary_data_insert() {
        let engine = PksEngine::open_memory().unwrap();

        let namespace = "binary_ns";
        engine.create_namespace(namespace).unwrap();

        let key = b"binary_key";
        let binary_data: Vec<u8> = (0..256).map(|i| i as u8).collect(); // 所有字节值

        let _offset = engine.insert(namespace, key, &binary_data).unwrap();

        let retrieved = engine.get(namespace, key).unwrap();
        assert_eq!(retrieved, Some(binary_data), "二进制数据应该精确存储");
    }

    /// 测试1.8：并发插入 - 验证多线程并发插入的安全性
    #[test]
    fn test_concurrent_insert() {
        let engine = Arc::new(PksEngine::open_memory().unwrap());

        let namespace = "concurrent_ns".to_string();
        engine.create_namespace(&namespace).unwrap();

        let num_threads = 10;
        let inserts_per_thread = 100;

        let mut handles = vec![];

        for thread_id in 0..num_threads {
            let engine_clone = Arc::clone(&engine);
            let ns_clone = namespace.clone();

            let handle = std::thread::spawn(move || {
                let mut offsets = Vec::new();
                for i in 0..inserts_per_thread {
                    let key = format!("thread_{}_key_{}", thread_id, i);
                    let value = format!("value_{}", i);
                    let offset = engine_clone
                        .insert(&ns_clone, key.as_bytes(), value.as_bytes())
                        .unwrap();
                    offsets.push(offset);
                }
                offsets
            });

            handles.push(handle);
        }

        // 等待所有线程完成
        let mut all_offsets = Vec::new();
        for handle in handles {
            let offsets = handle.join().unwrap();
            all_offsets.extend(offsets);
        }

        // 验证所有插入都成功
        assert_eq!(all_offsets.len(), num_threads * inserts_per_thread);

        // 验证数据完整性
        for thread_id in 0..num_threads {
            for i in 0..inserts_per_thread {
                let key = format!("thread_{}_key_{}", thread_id, i);
                let expected_value = format!("value_{}", i);
                let retrieved = engine.get(&namespace, key.as_bytes()).unwrap();
                assert_eq!(retrieved, Some(expected_value.into_bytes()));
            }
        }
    }

    /// 测试1.9：特殊字符key处理 - 验证特殊字符key的存储
    #[test]
    fn test_special_character_keys() {
        let engine = PksEngine::open_memory().unwrap();

        let namespace = "special_ns";
        engine.create_namespace(namespace).unwrap();

        let special_keys = vec![
            b"key_with_underscore".to_vec(),
            b"key-with-dash".to_vec(),
            b"key.with.dot".to_vec(),
            b"key:with:colon".to_vec(),
            b"key/with/slash".to_vec(),
            b"key with space".to_vec(),
            b"key\nwith\nnewline".to_vec(),
            b"key\twith\ttab".to_vec(),
        ];

        for (i, key) in special_keys.iter().enumerate() {
            let value = format!("value_{}", i);
            engine.insert(namespace, key, value.as_bytes()).unwrap();
        }

        // 验证所有特殊字符key都可以正确读取
        for (i, key) in special_keys.iter().enumerate() {
            let expected_value = format!("value_{}", i);
            let retrieved = engine.get(namespace, key).unwrap();
            assert_eq!(retrieved, Some(expected_value.into_bytes()));
        }
    }

    /// 测试1.10：中文UTF-8数据插入 - 验证UTF-8编码支持
    #[test]
    fn test_utf8_chinese_data() {
        let engine = PksEngine::open_memory().unwrap();

        let namespace = "utf8_ns";
        engine.create_namespace(namespace).unwrap();

        let chinese_key = "用户_张三";
        let chinese_value =
            r#"{"name":"张三","age":25,"city":"北京","description":"这是一个测试用户"}"#;

        let offset = engine
            .insert(namespace, chinese_key.as_bytes(), chinese_value.as_bytes())
            .unwrap();

        assert!(offset > 0, "中文数据插入应该成功");

        let retrieved = engine.get(namespace, chinese_key.as_bytes()).unwrap();
        assert_eq!(
            retrieved,
            Some(chinese_value.as_bytes().to_vec()),
            "中文数据应该正确存储"
        );
    }
}
