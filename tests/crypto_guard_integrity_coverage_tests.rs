// crypto_guard 随 crypto-gm feature 门控；关闭时本文件不参与编译。
#![cfg(feature = "crypto-gm")]
//! crypto_guard::integrity 覆盖率加固测试
//!
//! 覆盖 src/storage/crypto_guard/integrity.rs：
//! - IntegrityRecord 序列化/反序列化往返（带/不带 SM2 签名）
//! - from_bytes 错误路径（数据过短 / 签名截断）
//! - byte_size 计算
//! - sm9_kdf（单块 / 多块 ct 递增 / 截断 / 确定性 / 块间独立）
//!
//! 经 pub 重新导出 `pks_db::storage::crypto_guard::{IntegrityRecord, sm9_kdf, SM2_SIG_SIZE, SM3_HASH_SIZE}`。

use pks_db::storage::crypto_guard::{IntegrityRecord, SM2_SIG_SIZE, SM3_HASH_SIZE, sm9_kdf};

#[test]
fn integrity_constants_sane() {
    assert_eq!(SM3_HASH_SIZE, 32);
    assert_eq!(SM2_SIG_SIZE, 64);
}

fn sample_hash() -> [u8; SM3_HASH_SIZE] {
    let mut h = [0u8; SM3_HASH_SIZE];
    for (i, b) in h.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(7);
    }
    h
}

fn sample_sig() -> [u8; SM2_SIG_SIZE] {
    let mut s = [0u8; SM2_SIG_SIZE];
    for (i, b) in s.iter_mut().enumerate() {
        *b = (250u8).wrapping_sub(i as u8);
    }
    s
}

#[test]
fn integrity_record_without_signature_roundtrip() {
    let rec = IntegrityRecord::new(sample_hash(), None);
    assert_eq!(rec.byte_size(), SM3_HASH_SIZE + 1); // 33

    let bytes = rec.to_bytes();
    assert_eq!(bytes.len(), rec.byte_size());
    assert_eq!(&bytes[..SM3_HASH_SIZE], &sample_hash());
    assert_eq!(bytes[SM3_HASH_SIZE], 0); // 无签名标志

    let restored = IntegrityRecord::from_bytes(&bytes).unwrap();
    assert_eq!(restored.hash, rec.hash);
    assert!(restored.signature.is_none());
}

#[test]
fn integrity_record_with_signature_roundtrip() {
    let rec = IntegrityRecord::new(sample_hash(), Some(sample_sig()));
    assert_eq!(rec.byte_size(), SM3_HASH_SIZE + 1 + SM2_SIG_SIZE); // 97

    let bytes = rec.to_bytes();
    assert_eq!(bytes.len(), rec.byte_size());
    assert_eq!(bytes[SM3_HASH_SIZE], 1); // 有签名标志

    let restored = IntegrityRecord::from_bytes(&bytes).unwrap();
    assert_eq!(restored.hash, rec.hash);
    assert_eq!(restored.signature, Some(sample_sig()));
}

#[test]
fn integrity_from_bytes_too_short_returns_none() {
    // < SM3_HASH_SIZE + 1 = 33 字节
    let short = vec![0u8; 10];
    assert!(IntegrityRecord::from_bytes(&short).is_none());
}

#[test]
fn integrity_from_bytes_truncated_signature_returns_none() {
    // 声明有签名但签名数据不足 64 字节
    let mut bad = Vec::new();
    bad.extend_from_slice(&sample_hash());
    bad.push(1); // 有签名标志
    bad.extend_from_slice(&[0xAA; 20]); // 远不足 64 字节
    assert!(bad.len() < SM3_HASH_SIZE + 1 + SM2_SIG_SIZE);
    assert!(IntegrityRecord::from_bytes(&bad).is_none());
}

#[test]
fn integrity_from_bytes_exact_signature_boundary() {
    // 恰好 SM3_HASH_SIZE+1+SM2_SIG_SIZE 字节且有签名 → 成功
    let rec = IntegrityRecord::new(sample_hash(), Some(sample_sig()));
    let bytes = rec.to_bytes();
    assert_eq!(bytes.len(), SM3_HASH_SIZE + 1 + SM2_SIG_SIZE);
    assert!(IntegrityRecord::from_bytes(&bytes).is_some());

    // 多一个尾部字节仍能解析（取前 N 字节，from_bytes 不校验精确长度）
    let mut padded = bytes.clone();
    padded.push(0);
    let r = IntegrityRecord::from_bytes(&padded).unwrap();
    assert_eq!(r.hash, sample_hash());
}

// ---------------------------------------------------------------------------
// sm9_kdf
// ---------------------------------------------------------------------------

#[test]
fn sm9_kdf_zero_length_returns_empty() {
    assert!(sm9_kdf(b"anything", 0).is_empty());
}

#[test]
fn sm9_kdf_single_block_length() {
    let out = sm9_kdf(b"z-material", 32);
    assert_eq!(out.len(), 32);
}

#[test]
fn sm9_kdf_multi_block_length_and_truncation() {
    // klen=40 → 2 块：ct=1 产出 32 字节 + ct=2 产出取前 8 字节
    let out = sm9_kdf(b"z-material", 40);
    assert_eq!(out.len(), 40);
}

#[test]
fn sm9_kdf_deterministic() {
    let a = sm9_kdf(b"fixed-z", 64);
    let b = sm9_kdf(b"fixed-z", 64);
    assert_eq!(a, b);
}

#[test]
fn sm9_kdf_different_input_different_output() {
    let a = sm9_kdf(b"input-a", 32);
    let b = sm9_kdf(b"input-b", 32);
    assert_ne!(a, b);
}

#[test]
fn sm9_kdf_blocks_are_distinct_and_prefix_stable() {
    // 块独立性：ct=1 vs ct=2 产出的 32 字节段应不同（几乎必然）。
    let full = sm9_kdf(b"distinctness-z", 64);
    let block1 = &full[..32];
    let block2 = &full[32..];
    assert_ne!(block1, block2, "不同 ct 计数器应产生不同哈希块");

    // 前缀稳定：klen=32 的输出 == klen=64 输出的前 32 字节（同一 z、同一 ct=1 首块）
    let single = sm9_kdf(b"distinctness-z", 32);
    assert_eq!(&single[..], block1);
}

#[test]
fn sm9_kdf_large_multi_block() {
    // 跨多个块边界（5 块 = 160 字节，验证 ct 持续递增不溢出）
    let out = sm9_kdf(b"multi-z", 160);
    assert_eq!(out.len(), 160);
    // 各 32 字节块互不相同
    for i in 0..5 {
        for j in (i + 1)..5 {
            assert_ne!(&out[i * 32..(i + 1) * 32], &out[j * 32..(j + 1) * 32]);
        }
    }
}
