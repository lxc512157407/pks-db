// 测试大 key 的实际行为
use pks_db::storage::bitcask::core::BitcaskCore;
use pks_db::storage::core::StorageCore;

#[test]
fn test_large_key_behavior() {
    let core = BitcaskCore::open_memory().expect("Failed to create BitcaskCore");

    // 测试 1KB key
    let large_key = vec![b'x'; 1024];
    let value = b"test_value";

    let put_result = core.put_raw(&large_key, value);
    println!("put_raw 1KB key result: {:?}", put_result);

    if put_result.is_ok() {
        let get_result = core.get_raw(&large_key);
        println!("get_raw 1KB key result: {:?}", get_result);

        let exists_result = core.exists_raw(&large_key);
        println!("exists_raw 1KB key result: {:?}", exists_result);
    }

    // 测试 10KB key
    let very_large_key = vec![b'y'; 10240];
    let put_result2 = core.put_raw(&very_large_key, value);
    println!("put_raw 10KB key result: {:?}", put_result2);

    if put_result2.is_ok() {
        let get_result2 = core.get_raw(&very_large_key);
        println!("get_raw 10KB key result: {:?}", get_result2);
    }
}
