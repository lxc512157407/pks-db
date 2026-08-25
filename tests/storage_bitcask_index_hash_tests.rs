//! hash 模块单元测试

use pks_db::storage::bitcask::index::hash_key;

#[test]
fn test_hash_distribution() {
    let mut hashes = std::collections::HashSet::new();
    for i in 0..10000u64 {
        let key = format!("stress-key-{:08}", i);
        let h = hash_key(key.as_bytes());
        hashes.insert(h);
    }
    assert!(hashes.len() > 9990, "too many hash collisions");
}

#[test]
fn test_hash_key_consistency() {
    let key = b"consistency-test-key";
    let h1 = hash_key(key);
    let h2 = hash_key(key);
    let h3 = hash_key(key);
    assert_eq!(h1, h2);
    assert_eq!(h2, h3);
}

#[test]
fn test_hash_key_different_keys() {
    let keys: Vec<Vec<u8>> = (0..1000)
        .map(|i| format!("unique-key-{:06}", i).into_bytes())
        .collect();
    let hashes: std::collections::HashSet<u64> = keys.iter().map(|k| hash_key(k)).collect();
    assert_eq!(
        hashes.len(),
        1000,
        "different keys must produce different hashes"
    );
}

#[test]
fn test_hash_key_edge_cases() {
    let _ = hash_key(b"");
    let _ = hash_key(b"a");
    let _ = hash_key(b"ab");
    let _ = hash_key(b"abcd");
    let _ = hash_key(b"abcdefgh");
    let _ = hash_key(b"abcdefghijklmnop");
    let _ = hash_key(b"abcdefghijklmnopqrstuvwx");
    let _ = hash_key(&vec![0xABu8; 1024]);
    let _ = hash_key(&[0u8; 64]);
    let _ = hash_key(&[0xFFu8; 64]);
}
