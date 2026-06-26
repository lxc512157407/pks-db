//! SM9 哈希函数测试（自 src/crypto/sm9/hash.rs 迁移，铁律 16）

use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::sm9::hash::hash_to_scalar;

/// hash_to_scalar 确定性（同一输入同一输出）
#[test]
fn hash_to_scalar_deterministic() {
    let curve = Sm9Curve::params();
    let a = hash_to_scalar(b"test-id", &curve.n).unwrap();
    let b = hash_to_scalar(b"test-id", &curve.n).unwrap();
    assert_eq!(a, b);
}

/// hash_to_scalar 不同输入产生不同输出
#[test]
fn hash_to_scalar_different_inputs_different_outputs() {
    let curve = Sm9Curve::params();
    let a = hash_to_scalar(b"alice", &curve.n).unwrap();
    let b = hash_to_scalar(b"bob", &curve.n).unwrap();
    assert_ne!(a, b, "不同标识应产生不同哈希值");
}
