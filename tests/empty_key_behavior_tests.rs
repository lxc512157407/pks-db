// 测试空 key 的实际行为
use pks_db::storage::bitcask::core::BitcaskCore;
use pks_db::storage::core::StorageCore;

#[test]
fn test_empty_key_behavior() {
    let core = BitcaskCore::open_memory().expect("Failed to create BitcaskCore");

    let empty_key = b"";
    let value = b"test_value";

    // 测试 put_raw 空 key
    let put_result = core.put_raw(empty_key, value);
    println!("put_raw empty key result: {:?}", put_result);

    // 测试 get_raw 空 key
    let get_result = core.get_raw(empty_key);
    println!("get_raw empty key result: {:?}", get_result);

    // 测试 exists_raw 空 key
    let exists_result = core.exists_raw(empty_key);
    println!("exists_raw empty key result: {:?}", exists_result);
}
