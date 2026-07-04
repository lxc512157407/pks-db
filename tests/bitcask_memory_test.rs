// Bitcask 内存测试 - 检查内存分配
use pks_db::storage::bitcask::core::BitcaskCore;
use pks_db::storage::core::StorageCore;

#[test]
fn test_bitcask_memory_allocation() {
    // 测试不同大小的 value
    for i in 0..10 {
        let core = BitcaskCore::open_memory().expect("Failed to create BitcaskCore");

        let key = format!("key_{}", i);
        let value = vec![b'x'; 5000]; // 超过 SEPARATION_THRESHOLD (4096)

        println!("Test {}: key={}, value_len={}", i, key, value.len());
        let put_result = core.put_raw(key.as_bytes(), &value);
        println!("put_raw result: {:?}", put_result);

        if put_result.is_ok() {
            let get_result = core.get_raw(key.as_bytes());
            println!("get_raw result: {:?}", get_result);
        }

        // 显式释放 core
        drop(core);
    }
}
