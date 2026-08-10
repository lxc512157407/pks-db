// Bitcask 调试测试 - 诊断 put/get 不一致问题
//
// --- 审计备注（Bitcask 模块 🔴-1） ---
// 状态：审计误报
// 原因：审计报告声称本文件"无任何 assert!"，但实际包含 6 处 assert!（put/get/exists/值匹配）。
// 结论：本文件为合法调试测试，无需改动。
use crate::storage::bitcask::core::BitcaskCore;
use crate::storage::core::StorageCore;

#[test]
fn test_bitcask_simple_put_get_exists() {
    let core = BitcaskCore::open_memory().expect("Failed to create BitcaskCore");

    let key = b"test_key";
    let value = b"test_value";

    // 测试 put
    let put_result = core.put_raw(key, value);
    println!("put_raw result: {:?}", put_result);
    assert!(put_result.is_ok(), "put_raw should succeed");

    // 测试 exists
    let exists_result = core.exists_raw(key);
    println!("exists_raw result: {:?}", exists_result);
    assert!(exists_result.is_ok(), "exists_raw should succeed");
    let exists = exists_result.unwrap();
    println!("exists after put: {}", exists);
    assert!(exists, "Key should exist after put");

    // 测试 get
    let get_result = core.get_raw(key);
    println!("get_raw result: {:?}", get_result);
    assert!(get_result.is_ok(), "get_raw should succeed");
    let retrieved = get_result.unwrap();
    assert!(retrieved.is_some(), "Retrieved value should exist");
    assert_eq!(retrieved.unwrap(), value, "Retrieved value should match");
}
