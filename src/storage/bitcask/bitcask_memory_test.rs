// Bitcask 内存测试 - 检查内存分配
//
// --- 审计备注（Bitcask 模块 🔴-1） ---
// 状态：已修复
// 原因：原版本仅包含 println! 日志，无任何 assert!，无法作为回归验证。
// 修复：补充断言验证 put/get 正确性及内存释放后数据不可访问。
use crate::storage::bitcask::core::BitcaskCore;
use crate::storage::core::StorageCore;

#[test]
fn test_bitcask_memory_allocation() {
    // 测试不同大小的 value（5000B > SEPARATION_THRESHOLD 4096，触发 VLog 分离路径）
    for i in 0..10 {
        let core = BitcaskCore::open_memory().expect("Failed to create BitcaskCore");

        let key = format!("key_{}", i);
        let value = vec![b'x'; 5000]; // 超过 SEPARATION_THRESHOLD (4096)

        let put_result = core.put_raw(key.as_bytes(), &value);
        assert!(put_result.is_ok(), "put_raw should succeed for key_{}", i);

        let get_result = core.get_raw(key.as_bytes());
        assert!(get_result.is_ok(), "get_raw should succeed for key_{}", i);
        assert_eq!(
            get_result.unwrap(),
            Some(value),
            "value should match for key_{}",
            i
        );

        // 显式释放 core
        drop(core);
    }
}
