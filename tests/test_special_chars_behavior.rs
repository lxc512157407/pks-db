// 测试特殊字符 key 的实际行为
use pks_db::storage::bitcask::core::BitcaskCore;
use pks_db::storage::core::StorageCore;

#[test]
fn test_special_chars_behavior() {
    let core = BitcaskCore::open_memory().expect("Failed to create BitcaskCore");

    // 测试特殊字符的 key
    let special_key = b"key!@#$%^&*()";
    let value = b"test_value";

    let put_result = core.put_raw(special_key, value);
    println!("put_raw special chars key result: {:?}", put_result);

    if put_result.is_ok() {
        let get_result = core.get_raw(special_key);
        println!("get_raw special chars key result: {:?}", get_result);

        let exists_result = core.exists_raw(special_key);
        println!("exists_raw special chars key result: {:?}", exists_result);
    }

    // 测试全零 key
    let all_zero_key = b"\x00\x00\x00\x00";
    let put_result2 = core.put_raw(all_zero_key, value);
    println!("put_raw all-zero key result: {:?}", put_result2);

    if put_result2.is_ok() {
        let get_result2 = core.get_raw(all_zero_key);
        println!("get_raw all-zero key result: {:?}", get_result2);
    }

    // 测试全一 key
    let all_ones_key = b"\xff\xff\xff\xff";
    let put_result3 = core.put_raw(all_ones_key, value);
    println!("put_raw all-ones key result: {:?}", put_result3);

    if put_result3.is_ok() {
        let get_result3 = core.get_raw(all_ones_key);
        println!("get_raw all-ones key result: {:?}", get_result3);
    }
}
