//! storage/bitcask/core.rs 覆盖率测试
//!
//! 覆盖 BitcaskCore + StorageCore trait 实现全部 public API：
//! from_backend / open_memory / get_raw / put_raw / delete_raw /
//! exists_raw / flush / engine_name / backend

use pks_db::storage::bitcask::core::BitcaskCore;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::core::StorageCore;

// ═══════════════════════════════════════════════════════════════════
// 构造
// ═══════════════════════════════════════════════════════════════════

/// from_backend 从已有 BitcaskBackend 创建
#[test]
fn from_backend_creates_valid_core() {
    let backend = BitcaskBackend::open_memory().expect("创建内存后端失败");
    let core = BitcaskCore::from_backend(backend);
    assert_eq!(core.engine_name(), "bitcask_core");
}

/// open_memory 创建内存实例
#[test]
fn open_memory_creates_valid_core() {
    let core = BitcaskCore::open_memory().expect("创建内存 Core 失败");
    assert_eq!(core.engine_name(), "bitcask_core");
}

/// backend() 返回底层引用
#[test]
fn backend_returns_reference() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    let _b: &BitcaskBackend = core.backend();
}

// ═══════════════════════════════════════════════════════════════════
// get_raw — 键不存在 / 存在
// ═══════════════════════════════════════════════════════════════════

/// 未写入的键 → get_raw 返回 Ok(None)
#[test]
fn get_raw_returns_none_for_missing_key() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    let result = core.get_raw(b"no-such-key").expect("get_raw 不应出错");
    assert!(result.is_none());
}

/// 已写入的键 → get_raw 返回 Ok(Some(value))
#[test]
fn get_raw_returns_value_after_put() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    core.put_raw(b"k1", b"hello").expect("put_raw 失败");
    let result = core.get_raw(b"k1").expect("get_raw 失败");
    assert_eq!(result, Some(b"hello".to_vec()));
}

/// 写入空字节也能正确返回
#[test]
fn get_raw_returns_empty_bytes_after_put_empty() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    core.put_raw(b"empty", b"").expect("put_raw 失败");
    let result = core.get_raw(b"empty").expect("get_raw 失败");
    assert_eq!(result, Some(vec![]));
}

/// 大 value 往返正确
#[test]
fn get_raw_large_value_roundtrip() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    let large: Vec<u8> = (0..255).collect();
    core.put_raw(b"big", &large).expect("put_raw 失败");
    let result = core.get_raw(b"big").expect("get_raw 失败");
    assert_eq!(result, Some(large));
}

/// 二进制 key 正确
#[test]
fn get_raw_binary_key_roundtrip() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    let key: &[u8] = &[0x00, 0xFF, 0xAB, 0x42];
    core.put_raw(key, b"bin").expect("put_raw 失败");
    let result = core.get_raw(key).expect("get_raw 失败");
    assert_eq!(result, Some(b"bin".to_vec()));
}

// ═══════════════════════════════════════════════════════════════════
// put_raw — 覆盖 / 多 key
// ═══════════════════════════════════════════════════════════════════

/// 覆盖写入 → 最新值生效
#[test]
fn put_raw_overwrites_existing_key() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    core.put_raw(b"over", b"v1").expect("put_raw 失败");
    core.put_raw(b"over", b"v2").expect("put_raw 覆盖失败");
    let result = core.get_raw(b"over").expect("get_raw 失败");
    assert_eq!(result, Some(b"v2".to_vec()));
}

/// 多 key 独立存储
#[test]
fn put_raw_multiple_keys_independent() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    core.put_raw(b"a", b"1").expect("put_raw a 失败");
    core.put_raw(b"b", b"2").expect("put_raw b 失败");
    core.put_raw(b"c", b"3").expect("put_raw c 失败");
    assert_eq!(core.get_raw(b"a").unwrap(), Some(b"1".to_vec()));
    assert_eq!(core.get_raw(b"b").unwrap(), Some(b"2".to_vec()));
    assert_eq!(core.get_raw(b"c").unwrap(), Some(b"3".to_vec()));
}

// ═══════════════════════════════════════════════════════════════════
// delete_raw
// ═══════════════════════════════════════════════════════════════════

/// 删除已存在的键 → 再查不存在
#[test]
fn delete_raw_removes_existing_key() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    core.put_raw(b"del-me", b"val").expect("put_raw 失败");
    assert!(core.exists_raw(b"del-me").expect("exists 失败"));

    core.delete_raw(b"del-me").expect("delete 失败");
    assert!(!core.exists_raw(b"del-me").expect("exists 失败"));
    assert!(core.get_raw(b"del-me").unwrap().is_none());
}

/// 删除不存在的键不报错
#[test]
fn delete_raw_missing_key_does_not_error() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    core.delete_raw(b"no-such").expect("删除不存在键不应报错");
}

/// 删除后重新写入可以再次读取
#[test]
fn delete_raw_then_rewrite_works() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    core.put_raw(b"recycle", b"old").unwrap();
    core.delete_raw(b"recycle").unwrap();
    core.put_raw(b"recycle", b"new").unwrap();
    assert_eq!(core.get_raw(b"recycle").unwrap(), Some(b"new".to_vec()));
}

// ═══════════════════════════════════════════════════════════════════
// exists_raw
// ═══════════════════════════════════════════════════════════════════

/// 不存在返回 false
#[test]
fn exists_raw_false_for_missing() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    assert!(!core.exists_raw(b"ghost").expect("exists 失败"));
}

/// 存在返回 true
#[test]
fn exists_raw_true_after_put() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    core.put_raw(b"real", b"x").unwrap();
    assert!(core.exists_raw(b"real").expect("exists 失败"));
}

/// 删除后返回 false
#[test]
fn exists_raw_false_after_delete() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    core.put_raw(b"temp", b"x").unwrap();
    assert!(core.exists_raw(b"temp").unwrap());
    core.delete_raw(b"temp").unwrap();
    assert!(!core.exists_raw(b"temp").unwrap());
}

// ═══════════════════════════════════════════════════════════════════
// flush
// ═══════════════════════════════════════════════════════════════════

/// flush 在内存后端不 panic
#[test]
fn flush_does_not_panic_on_memory_backend() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    core.put_raw(b"x", b"y").unwrap();
    core.flush().expect("flush 不应失败");
}

/// flush 后数据仍存在
#[test]
fn flush_preserves_data() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    core.put_raw(b"persist", b"data").unwrap();
    core.flush().unwrap();
    assert_eq!(core.get_raw(b"persist").unwrap(), Some(b"data".to_vec()));
}

// ═══════════════════════════════════════════════════════════════════
// engine_name
// ═══════════════════════════════════════════════════════════════════

/// engine_name 返回 bitcask_core
#[test]
fn engine_name_is_bitcask_core() {
    let core = BitcaskCore::open_memory().expect("创建失败");
    assert_eq!(core.engine_name(), "bitcask_core");
}
