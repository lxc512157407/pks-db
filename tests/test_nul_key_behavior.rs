// 测试 NUL 字节 key 的实际行为
use pks_db::storage::bitcask::core::BitcaskCore;
use pks_db::storage::core::StorageCore;

#[test]
fn test_nul_key_behavior() {
    let core = BitcaskCore::open_memory().expect("Failed to create BitcaskCore");

    // 测试包含 NUL 字节的 key
    let nul_key = b"key\0with\0nul";
    let value = b"test_value";

    let put_result = core.put_raw(nul_key, value);
    println!("put_raw NUL key result: {:?}", put_result);

    if put_result.is_ok() {
        let get_result = core.get_raw(nul_key);
        println!("get_raw NUL key result: {:?}", get_result);

        let exists_result = core.exists_raw(nul_key);
        println!("exists_raw NUL key result: {:?}", exists_result);
    }

    // 测试全 NUL 字节的 key
    let all_nul_key = b"\0\0\0\0";
    let put_result2 = core.put_raw(all_nul_key, value);
    println!("put_raw all NUL key result: {:?}", put_result2);

    if put_result2.is_ok() {
        let get_result2 = core.get_raw(all_nul_key);
        println!("get_raw all NUL key result: {:?}", get_result2);
    }
}
