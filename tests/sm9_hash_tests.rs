//! SM9 哈希函数测试（自 src/crypto/sm9/hash.rs 迁移，铁律 16）
//!
//! 原 `#[cfg(test)] mod tests { ... }` 内联块已迁出至本文件，
//! 以降低 src/ 内嵌测试比例（铁律 16：≤30%）。
//! 测试函数名、逻辑与断言与迁移前完全一致，仅调整 import 路径。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::sm9::hash::{ct_mod_reduce_u256, hash_to_scalar, mgf1_sm3, sub_words};

/// MGF1-SM3 空种子的确定性验证
#[test]
fn mgf1_sm3_empty_seed_produces_output() {
    let result = mgf1_sm3(b"", 64);
    assert_eq!(result.len(), 64);
    // 非全零
    assert_ne!(result, vec![0u8; 64]);
    // 确定性
    let result2 = mgf1_sm3(b"", 64);
    assert_eq!(result, result2);
}

/// MGF1-SM3 不同种子产生不同输出
#[test]
fn mgf1_sm3_different_seeds_different_outputs() {
    let a = mgf1_sm3(b"alice", 32);
    let b = mgf1_sm3(b"bob", 32);
    assert_ne!(a, b);
}

/// MGF1-SM3 输出可配置长度
#[test]
fn mgf1_sm3_output_length_is_configurable() {
    for len in [1, 16, 32, 33, 64, 100, 160] {
        let out = mgf1_sm3(b"test", len);
        assert_eq!(out.len(), len, "MGF1 output_len={len}");
    }
}

/// MGF1-SM3 多次迭代产生跨块输出
#[test]
fn mgf1_sm3_multi_block_consistency() {
    // 160 字节需要 5 块 SM3
    let out = mgf1_sm3(b"multi-block", 160);
    assert_eq!(out.len(), 160);

    // 前 32 字节应与单块一致
    let single = mgf1_sm3(b"multi-block", 32);
    assert_eq!(&out[..32], &single[..]);
}

/// ct_mod_reduce 在 h < n 时返回 h
#[test]
fn ct_mod_reduce_returns_h_when_h_less_than_n() {
    let n = U256::from_bytes_be(&[0xffu8; 32]).unwrap();
    let h = U256::from_bytes_be(&[0x7fu8; 32]).unwrap();
    let result = ct_mod_reduce_u256(&h, &n);
    assert_eq!(result, h);
}

/// ct_mod_reduce 在 n ≤ h < 2n 时返回 h - n
/// 0xFE/0x80 = 1.984 < 2，h mod n = h - n
#[test]
fn ct_mod_reduce_subtracts_n() {
    let n = U256::from_bytes_be(&[0x80u8; 32]).unwrap();
    let h = U256::from_bytes_be(&[0xfeu8; 32]).unwrap();
    let result = ct_mod_reduce_u256(&h, &n);
    // h / n = 0xFE / 0x80 = 1.984 < 2, so h mod n = h - n
    let (expected, _) = sub_words(&h.words, &n.words);
    assert_eq!(result, U256 { words: expected });
}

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
