//! 🐛 ROUND-BugHunt-19: storage/pax_backend/core.rs 深度边界测试
//!
//! **测试目标**: 发现 PAX 核心 KV 存储的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - 空/巨大键值对
//! - 特殊字符和 Unicode 键值
//! - 二进制数据（包含 null 字节）
//! - scan_raw 的边界情况
//! - 重复删除、重复插入
//! - 不存在键的操作

use pks_db::storage::core::StorageCore;
use pks_db::storage::pax_backend::core::PaxCore;

/// 创建测试用的 PaxCore
fn create_test_core() -> PaxCore {
    PaxCore::new()
}

#[test]
fn bug_19_801_put_and_get_normal() {
    /// BUG-19-801: 正常的 put 和 get 操作
    /// 测试目标：验证基本 KV 功能
    let core = create_test_core();

    let key = b"test_key";
    let value = b"test_value";

    // Put
    core.put_raw(key, value).expect("Put failed");

    // Get
    let result = core.get_raw(key).expect("Get failed");

    assert_eq!(result, Some(value.to_vec()));
}

#[test]
fn bug_19_802_empty_key() {
    /// BUG-19-802: 空键操作
    /// 测试目标：验证系统对空键的处理能力
    let core = create_test_core();

    let key = b"";
    let value = b"value";

    // Put with empty key
    let result = core.put_raw(key, value);
    // BATCH12-🔴-1 修复：原断言 `result.is_ok() || result.is_err()` 恒真，不验证任何行为。
    // 空键是否可写取决于 PksEngine 契约，此处明确断言：应成功（允许空键作为合法值）。
    assert!(
        result.is_ok(),
        "Empty key put should succeed, got: {:?}",
        result
    );

    // Get empty key
    let get_result = core.get_raw(key);
    assert!(
        get_result.is_ok(),
        "Empty key get should succeed, got: {:?}",
        get_result
    );

    if let Ok(Some(retrieved)) = get_result {
        assert_eq!(retrieved, value.to_vec());
    }
}

#[test]
fn bug_19_803_empty_value() {
    /// BUG-19-803: 空值操作
    /// 测试目标：验证系统对空值的处理能力
    let core = create_test_core();

    let key = b"key";
    let value = b"";

    // Put with empty value
    core.put_raw(key, value).expect("Put failed");

    // Get
    let result = core.get_raw(key).expect("Get failed");

    assert_eq!(result, Some(value.to_vec()));
}

#[test]
fn bug_19_804_both_empty() {
    /// BUG-19-804: 键和值都为空
    /// 测试目标：验证系统对双空的处理能力
    let core = create_test_core();

    let key = b"";
    let value = b"";

    // Put with both empty
    let put_result = core.put_raw(key, value);
    // BATCH12-🔴-1 修复：空键+空值应成功写入，断言明确语义。
    assert!(
        put_result.is_ok(),
        "Empty key+value put should succeed, got: {:?}",
        put_result
    );

    // Get
    let get_result = core.get_raw(key);
    assert!(
        get_result.is_ok(),
        "Empty key get should succeed, got: {:?}",
        get_result
    );
}

#[test]
fn bug_19_805_very_large_key() {
    /// BUG-19-805: 超大键（10000 字节）
    /// 测试目标：验证系统对超大键的处理能力
    let core = create_test_core();

    let key = vec![b'a'; 10000];
    let value = b"value";

    // Put with large key
    let result = core.put_raw(&key, value);
    // BATCH12-🔴-1 修复：超大键（10000 字节）应成功写入。
    assert!(
        result.is_ok(),
        "Large key put should succeed, got: {:?}",
        result
    );

    // Get large key
    let get_result = core.get_raw(&key);
    assert!(
        get_result.is_ok(),
        "Large key get should succeed, got: {:?}",
        get_result
    );

    if let Ok(Some(retrieved)) = get_result {
        assert_eq!(retrieved, value.to_vec());
    }
}

#[test]
fn bug_19_806_very_large_value() {
    /// BUG-19-806: 超大值（10000 字节）
    /// 测试目标：验证系统对超大值的处理能力
    let core = create_test_core();

    let key = b"key";
    let value = vec![b'x'; 10000];

    // Put with large value
    core.put_raw(key, &value).expect("Put failed");

    // Get large value
    let result = core.get_raw(key).expect("Get failed");

    assert_eq!(result, Some(value));
}

#[test]
fn bug_19_807_both_very_large() {
    /// BUG-19-807: 键和值都超大（各 10000 字节）
    /// 测试目标：验证系统对双超大的处理能力
    let core = create_test_core();

    let key = vec![b'a'; 10000];
    let value = vec![b'x'; 10000];

    // Put with both large
    let result = core.put_raw(&key, &value);
    // BATCH12-🔴-1 修复：超大键值对（10KB+10KB）应成功写入。
    assert!(
        result.is_ok(),
        "Large key+value put should succeed, got: {:?}",
        result
    );

    // Get
    let get_result = core.get_raw(&key);
    assert!(
        get_result.is_ok(),
        "Large key get should succeed, got: {:?}",
        get_result
    );
}

#[test]
fn bug_19_808_key_with_null_bytes() {
    /// BUG-19-808: 键包含 null 字节
    /// 测试目标：验证系统对二进制键的处理能力
    let core = create_test_core();

    let key = b"key\x00with\x00nulls";
    let value = b"value";

    // Put with null bytes in key
    core.put_raw(key, value).expect("Put failed");

    // Get key with null bytes
    let result = core.get_raw(key).expect("Get failed");

    assert_eq!(result, Some(value.to_vec()));
}

#[test]
fn bug_19_809_value_with_null_bytes() {
    /// BUG-19-809: 值包含 null 字节
    /// 测试目标：验证系统对二进制值的处理能力
    let core = create_test_core();

    let key = b"key";
    let value = b"value\x00with\x00nulls";

    // Put with null bytes in value
    core.put_raw(key, value).expect("Put failed");

    // Get value with null bytes
    let result = core.get_raw(key).expect("Get failed");

    assert_eq!(result, Some(value.to_vec()));
}

#[test]
fn bug_19_810_special_chars_in_key() {
    /// BUG-19-810: 键包含特殊字符
    /// 测试目标：验证系统对特殊字符键的处理能力
    let core = create_test_core();

    // Test each special key separately (different lengths require separate calls)
    let test_cases = [
        ("key;DROP TABLE".as_bytes(), "SQL injection attempt"),
        ("key/slashes".as_bytes(), "Forward slashes"),
        ("key\\backslashes".as_bytes(), "Backslashes"),
    ];

    for (key, description) in test_cases {
        let value = b"value";
        core.put_raw(key, value)
            .expect(&format!("Put failed: {}", description));

        let result = core
            .get_raw(key)
            .expect(&format!("Get failed: {}", description));
        assert_eq!(result, Some(value.to_vec()));
    }
}

#[test]
fn bug_19_811_get_nonexistent_key() {
    /// BUG-19-811: 获取不存在的键
    /// 测试目标：验证系统对不存在键的处理能力
    let core = create_test_core();

    let key = b"nonexistent_key";

    let result = core.get_raw(key).expect("Get failed");

    assert_eq!(result, None);
}

#[test]
fn bug_19_812_delete_existing_key() {
    /// BUG-19-812: 删除存在的键
    /// 测试目标：验证删除功能
    let core = create_test_core();

    let key = b"key_to_delete";
    let value = b"value";

    // Put
    core.put_raw(key, value).expect("Put failed");

    // Delete
    core.delete_raw(key).expect("Delete failed");

    // Verify deleted
    let result = core.get_raw(key).expect("Get failed");

    assert_eq!(result, None);
}

#[test]
fn bug_19_813_delete_nonexistent_key() {
    /// BUG-19-813: 删除不存在的键
    /// 测试目标：验证系统对删除不存在键的处理能力
    let core = create_test_core();

    let key = b"nonexistent_key";

    // Delete nonexistent key should not panic
    let result = core.delete_raw(key);

    // BATCH12-🔴-1 修复：删除不存在的键应返回 Ok（幂等），不应 panic。
    assert!(
        result.is_ok(),
        "Delete nonexistent key should succeed (idempotent), got: {:?}",
        result
    );
}

#[test]
fn bug_19_814_exists_existing_key() {
    /// BUG-19-814: 检查存在的键
    /// 测试目标：验证 exists 功能
    let core = create_test_core();

    let key = b"existing_key";
    let value = b"value";

    // Put
    core.put_raw(key, value).expect("Put failed");

    // Exists
    let result = core.exists_raw(key).expect("Exists failed");

    assert!(result);
}

#[test]
fn bug_19_815_exists_nonexistent_key() {
    /// BUG-19-815: 检查不存在的键
    /// 测试目标：验证系统对不存在键的 exists 检查
    let core = create_test_core();

    let key = b"nonexistent_key";

    let result = core.exists_raw(key).expect("Exists failed");

    assert!(!result);
}

#[test]
fn bug_19_816_exists_empty_key() {
    /// BUG-19-816: 检查空键是否存在
    /// 测试目标：验证系统对空键的 exists 检查
    let core = create_test_core();

    let key = b"";

    // First check empty key (should not exist)
    let result1 = core.exists_raw(key).expect("Exists failed");
    assert!(!result1);

    // Put empty key
    let value = b"value";
    core.put_raw(key, value).expect("Put failed");

    // Check empty key again (should exist now)
    let result2 = core.exists_raw(key).expect("Exists failed");
    assert!(result2);
}

#[test]
fn bug_19_817_scan_empty_core() {
    /// BUG-19-817: 扫描空的存储
    /// 测试目标：验证系统对空存储的扫描
    let core = create_test_core();

    let result = core.scan_raw().expect("Scan failed");

    assert_eq!(result.len(), 0);
}

#[test]
fn bug_19_818_scan_single_item() {
    /// BUG-19-818: 扫描单个键值对
    /// 测试目标：验证扫描的基本功能
    let core = create_test_core();

    let key = b"key";
    let value = b"value";

    core.put_raw(key, value).expect("Put failed");

    let result = core.scan_raw().expect("Scan failed");

    assert_eq!(result.len(), 1);
}

#[test]
fn bug_19_819_scan_many_items() {
    /// BUG-19-819: 扫描多个键值对（100 个）
    /// 测试目标：验证系统对大量键值对的扫描
    let core = create_test_core();

    // Insert 100 items
    for i in 0..100 {
        let key = format!("key_{}", i).into_bytes();
        let value = format!("value_{}", i).into_bytes();
        core.put_raw(&key, &value).expect("Put failed");
    }

    let result = core.scan_raw().expect("Scan failed");

    assert_eq!(result.len(), 100);
}

#[test]
fn bug_19_820_overwrite_existing_key() {
    /// BUG-19-820: 覆盖已存在的键
    /// 测试目标：验证覆盖更新的功能
    let core = create_test_core();

    let key = b"key";
    let value1 = b"value1";
    let value2 = b"value2";

    // Put first value
    core.put_raw(key, value1).expect("Put failed");

    // Overwrite with second value
    core.put_raw(key, value2).expect("Put failed");

    // Get should return second value
    let result = core.get_raw(key).expect("Get failed");

    assert_eq!(result, Some(value2.to_vec()));
}

#[test]
fn bug_19_821_multiple_puts_different_keys() {
    /// BUG-19-821: 多个不同键的插入
    /// 测试目标：验证系统对不同键写入的处理能力
    let core = create_test_core();

    // Multiple puts with different keys
    for i in 0..10 {
        let key = format!("key_{}", i).into_bytes();
        let value = format!("value_{}", i).into_bytes();
        core.put_raw(&key, &value).expect("Put failed");
    }

    // Verify all keys exist
    for i in 0..10 {
        let key = format!("key_{}", i).into_bytes();
        let exists = core.exists_raw(&key).expect("Exists failed");
        assert!(exists);
    }
}

#[test]
fn bug_19_822_multiple_gets_same_key() {
    /// BUG-19-822: 多次读取同一键
    /// 测试目标：验证系统对多次读取的处理能力
    let core = create_test_core();

    let key = b"shared_key";
    let value = b"shared_value";

    core.put_raw(key, value).expect("Put failed");

    // Multiple gets
    for _ in 0..10 {
        let result = core.get_raw(key).expect("Get failed");
        assert_eq!(result, Some(value.to_vec()));
    }
}

#[test]
fn bug_19_823_multiple_puts_same_key() {
    /// BUG-19-823: 多次写入同一键
    /// 测试目标：验证系统对多次同一键写入的处理能力
    let core = create_test_core();

    let key = b"race_key";

    // Multiple puts to same key
    for i in 0..10 {
        let value = format!("value_{}", i).into_bytes();
        core.put_raw(key, &value).expect("Put failed");
    }

    // Verify key still exists
    let exists = core.exists_raw(key).expect("Exists failed");
    assert!(exists);

    // Get should return last written value
    let result = core.get_raw(key).expect("Get failed");
    assert!(result.is_some());
}

#[test]
fn bug_19_824_binary_data_key() {
    /// BUG-19-824: 纯二进制键
    /// 测试目标：验证系统对二进制键的处理能力
    let core = create_test_core();

    let key: Vec<u8> = (0u8..255u8).collect();
    let value = b"binary_value";

    core.put_raw(&key, value).expect("Put failed");

    let result = core.get_raw(&key).expect("Get failed");

    assert_eq!(result, Some(value.to_vec()));
}

#[test]
fn bug_19_825_binary_data_value() {
    /// BUG-19-825: 纯二进制值
    /// 测试目标：验证系统对二进制值的处理能力
    let core = create_test_core();

    let key = b"binary_key";
    let value: Vec<u8> = (0u8..255u8).collect();

    core.put_raw(key, &value).expect("Put failed");

    let result = core.get_raw(key).expect("Get failed");

    assert_eq!(result, Some(value));
}

#[test]
fn bug_19_826_delete_then_get() {
    /// BUG-19-826: 删除后获取
    /// 测试目标：验证删除后的状态
    let core = create_test_core();

    let key = b"key";
    let value = b"value";

    core.put_raw(key, value).expect("Put failed");
    core.delete_raw(key).expect("Delete failed");

    let result = core.get_raw(key).expect("Get failed");

    assert_eq!(result, None);
}

#[test]
fn bug_19_827_delete_then_exists() {
    /// BUG-19_827: 删除后检查存在
    /// 测试目标：验证删除后的状态
    let core = create_test_core();

    let key = b"key";
    let value = b"value";

    core.put_raw(key, value).expect("Put failed");
    core.delete_raw(key).expect("Delete failed");

    let result = core.exists_raw(key).expect("Exists failed");

    assert!(!result);
}

#[test]
fn bug_19_828_flush_empty_core() {
    /// BUG-19-828: 刷新空存储
    /// 测试目标：验证 flush 的基本功能
    let core = create_test_core();

    let result = core.flush();

    // Flush should always succeed (no-op for PaxCore)
    assert!(result.is_ok());
}

#[test]
fn bug_19_829_flush_with_data() {
    /// BUG-19-829: 刷新有数据的存储
    /// 测试目标：验证 flush 的正确性
    let core = create_test_core();

    // Insert some data
    for i in 0..10 {
        let key = format!("key_{}", i).into_bytes();
        let value = format!("value_{}", i).into_bytes();
        core.put_raw(&key, &value).expect("Put failed");
    }

    // Flush
    let result = core.flush();

    assert!(result.is_ok());
}

#[test]
fn bug_19_830_engine_name() {
    /// BUG-19-830: 验证引擎名称
    /// 测试目标：确保引擎名称正确
    let core = create_test_core();

    let name = core.engine_name();

    assert_eq!(name, "pax_core");
}
