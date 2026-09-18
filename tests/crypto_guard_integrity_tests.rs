#![cfg(feature = "crypto-gm")]
//! crypto_guard/integrity.rs 覆盖率测试
//!
//! 覆盖 IntegrityRecord 全部方法 + sm9_kdf

use pks_db::storage::crypto_guard::{IntegrityRecord, SM2_SIG_SIZE, SM3_HASH_SIZE, sm9_kdf};

// ═══════════════════════════════════════════════════════════════════
// IntegrityRecord::new + 字段
// ═══════════════════════════════════════════════════════════════════

/// 不带签名构造
#[test]
fn integrity_new_without_signature() {
    let hash = [0xAA; SM3_HASH_SIZE];
    let rec = IntegrityRecord::new(hash, None);
    assert_eq!(rec.hash, hash);
    assert!(rec.signature.is_none());
}

/// 带签名构造
#[test]
fn integrity_new_with_signature() {
    let hash = [0x11; SM3_HASH_SIZE];
    let sig = [0x22; SM2_SIG_SIZE];
    let rec = IntegrityRecord::new(hash, Some(sig));
    assert_eq!(rec.hash, hash);
    assert_eq!(rec.signature, Some(sig));
}

// ═══════════════════════════════════════════════════════════════════
// to_bytes / from_bytes roundtrip
// ═══════════════════════════════════════════════════════════════════

/// 无签名 → to_bytes → from_bytes roundtrip
#[test]
fn integrity_to_from_bytes_no_signature_roundtrip() {
    let hash = [0xAB; SM3_HASH_SIZE];
    let rec = IntegrityRecord::new(hash, None);

    let bytes = rec.to_bytes();
    assert_eq!(bytes.len(), SM3_HASH_SIZE + 1); // 32 + 1 flag

    let decoded = IntegrityRecord::from_bytes(&bytes).expect("反序列化应成功");
    assert_eq!(decoded.hash, hash);
    assert!(decoded.signature.is_none());
}

/// 有签名 → to_bytes → from_bytes roundtrip
#[test]
fn integrity_to_from_bytes_with_signature_roundtrip() {
    let hash = [0xCD; SM3_HASH_SIZE];
    let sig = [0xEF; SM2_SIG_SIZE];
    let rec = IntegrityRecord::new(hash, Some(sig));

    let bytes = rec.to_bytes();
    assert_eq!(bytes.len(), SM3_HASH_SIZE + 1 + SM2_SIG_SIZE);

    let decoded = IntegrityRecord::from_bytes(&bytes).expect("反序列化应成功");
    assert_eq!(decoded.hash, hash);
    assert_eq!(decoded.signature, Some(sig));
}

/// 全零 hash + 全零签名往返
#[test]
fn integrity_all_zero_roundtrip() {
    let hash = [0x00; SM3_HASH_SIZE];
    let sig = [0x00; SM2_SIG_SIZE];
    let rec = IntegrityRecord::new(hash, Some(sig));

    let decoded = IntegrityRecord::from_bytes(&rec.to_bytes()).expect("反序列化应成功");
    assert_eq!(decoded.hash, [0x00; SM3_HASH_SIZE]);
    assert_eq!(decoded.signature, Some([0x00; SM2_SIG_SIZE]));
}

/// 全 FF hash + 全 FF 签名往返
#[test]
fn integrity_all_ff_roundtrip() {
    let hash = [0xFF; SM3_HASH_SIZE];
    let sig = [0xFF; SM2_SIG_SIZE];
    let rec = IntegrityRecord::new(hash, Some(sig));

    let decoded = IntegrityRecord::from_bytes(&rec.to_bytes()).expect("反序列化应成功");
    assert_eq!(decoded.hash, [0xFF; SM3_HASH_SIZE]);
    assert_eq!(decoded.signature, Some([0xFF; SM2_SIG_SIZE]));
}

// ═══════════════════════════════════════════════════════════════════
// byte_size
// ═══════════════════════════════════════════════════════════════════

/// 无签名 byte_size = SM3_HASH_SIZE + 1
#[test]
fn integrity_byte_size_no_signature() {
    let rec = IntegrityRecord::new([0; SM3_HASH_SIZE], None);
    assert_eq!(rec.byte_size(), SM3_HASH_SIZE + 1);
}

/// 有签名 byte_size = SM3_HASH_SIZE + 1 + SM2_SIG_SIZE
#[test]
fn integrity_byte_size_with_signature() {
    let rec = IntegrityRecord::new([0; SM3_HASH_SIZE], Some([0; SM2_SIG_SIZE]));
    assert_eq!(rec.byte_size(), SM3_HASH_SIZE + 1 + SM2_SIG_SIZE);
}

/// byte_size 与 to_bytes().len() 一致
#[test]
fn integrity_byte_size_matches_to_bytes_len() {
    let rec_no_sig = IntegrityRecord::new([1; SM3_HASH_SIZE], None);
    assert_eq!(rec_no_sig.byte_size(), rec_no_sig.to_bytes().len());

    let rec_sig = IntegrityRecord::new([2; SM3_HASH_SIZE], Some([3; SM2_SIG_SIZE]));
    assert_eq!(rec_sig.byte_size(), rec_sig.to_bytes().len());
}

// ═══════════════════════════════════════════════════════════════════
// from_bytes 错误路径
// ═══════════════════════════════════════════════════════════════════

/// 空字节 → None
#[test]
fn integrity_from_bytes_empty() {
    assert!(IntegrityRecord::from_bytes(&[]).is_none());
}

/// 仅 1 字节 → None（不够 SM3_HASH_SIZE+1）
#[test]
fn integrity_from_bytes_too_short() {
    assert!(IntegrityRecord::from_bytes(&[0x00]).is_none());
}

/// 恰好 SM3_HASH_SIZE 字节（缺 flag）→ None
#[test]
fn integrity_from_bytes_exactly_hash_size() {
    let data = vec![0x00; SM3_HASH_SIZE];
    assert!(IntegrityRecord::from_bytes(&data).is_none());
}

/// SM3_HASH_SIZE + 1 字节，flag=1 但缺签名数据 → None
#[test]
fn integrity_from_bytes_has_sig_flag_but_truncated() {
    let mut data = vec![0x00; SM3_HASH_SIZE];
    data.push(1); // has_sig = true，但后面没有签名数据
    // 总长度 = SM3_HASH_SIZE + 1，不足 SM3_HASH_SIZE + 1 + SM2_SIG_SIZE
    assert!(IntegrityRecord::from_bytes(&data).is_none());
}

/// has_sig flag=0 → 成功（无签名），忽略尾部多余字节
#[test]
fn integrity_from_bytes_no_sig_with_trailing_bytes() {
    let mut data = vec![0x42; SM3_HASH_SIZE];
    data.push(0); // has_sig = false
    data.push(0xFF); // 尾部多余
    data.push(0xFF);

    let rec = IntegrityRecord::from_bytes(&data).expect("应成功");
    assert_eq!(rec.hash, [0x42; SM3_HASH_SIZE]);
    assert!(rec.signature.is_none());
}

/// has_sig flag 非零（如 0xFF）→ 视为有签名
#[test]
fn integrity_from_bytes_nonzero_flag_treated_as_has_sig() {
    let mut data = vec![0x00; SM3_HASH_SIZE];
    data.push(0xFF); // 非零即视为有签名
    data.extend_from_slice(&[0xAA; SM2_SIG_SIZE]);

    let rec = IntegrityRecord::from_bytes(&data).expect("应成功");
    assert!(rec.signature.is_some());
}

/// 签名数据恰好卡在边界
#[test]
fn integrity_from_bytes_exact_sig_boundary() {
    let mut data = vec![0x11; SM3_HASH_SIZE];
    data.push(1); // has_sig
    data.extend_from_slice(&[0x22; SM2_SIG_SIZE]);
    // 总长度 = SM3_HASH_SIZE + 1 + SM2_SIG_SIZE，恰好在边界

    let rec = IntegrityRecord::from_bytes(&data).expect("应成功");
    assert_eq!(rec.signature, Some([0x22; SM2_SIG_SIZE]));
}

// ═══════════════════════════════════════════════════════════════════
// sm9_kdf
// ═══════════════════════════════════════════════════════════════════

/// 基本派生：klen=32
#[test]
fn sm9_kdf_basic_32() {
    let z = b"shared secret";
    let key = sm9_kdf(z, 32);
    assert_eq!(key.len(), 32);
}

/// klen=0 → 空输出
#[test]
fn sm9_kdf_zero_length() {
    let key = sm9_kdf(b"test", 0);
    assert!(key.is_empty());
}

/// 确定性：相同输入 → 相同输出
#[test]
fn sm9_kdf_deterministic() {
    let z = b"deterministic test";
    assert_eq!(sm9_kdf(z, 64), sm9_kdf(z, 64));
}

/// 不同 z → 不同输出
#[test]
fn sm9_kdf_different_z_different_output() {
    assert_ne!(sm9_kdf(b"aaa", 32), sm9_kdf(b"bbb", 32));
}

/// 不同 klen → 不同输出（前缀相同）
#[test]
fn sm9_kdf_different_klen() {
    let k32 = sm9_kdf(b"key", 32);
    let k64 = sm9_kdf(b"key", 64);
    assert_eq!(k64[..32], k32[..]);
}

/// 非 32 对齐的 klen
#[test]
fn sm9_kdf_unaligned_length() {
    let key = sm9_kdf(b"unaligned", 17);
    assert_eq!(key.len(), 17);
}

/// klen > 32（多轮 SM3）
#[test]
fn sm9_kdf_multi_round() {
    let key = sm9_kdf(b"multi", 100);
    assert_eq!(key.len(), 100);
}

/// 空 z → 仍可派生
#[test]
fn sm9_kdf_empty_z() {
    let key = sm9_kdf(&[], 16);
    assert_eq!(key.len(), 16);
    assert_ne!(key, vec![0u8; 16], "空 z 也应产生非平凡输出");
}

/// 大 klen
#[test]
fn sm9_kdf_large_length() {
    let key = sm9_kdf(b"large", 256);
    assert_eq!(key.len(), 256);
}

/// 单字节 z
#[test]
fn sm9_kdf_single_byte_z() {
    let key = sm9_kdf(&[0x42], 32);
    assert_eq!(key.len(), 32);
}


// ═══════════════════════════════════════════════════════════════════
// 合并自 crypto_guard_integrity_coverage_tests.rs（2026-09-19 铁律 17
// 冲突清偿：coverage 版与正版语义重叠 ~95%，独有面收编于此）
// ═══════════════════════════════════════════════════════════════════

/// 常量健全性（SM3 32B / SM2 签名 64B——协议层依赖的硬约束）
#[test]
fn integrity_constants_sane() {
    assert_eq!(SM3_HASH_SIZE, 32);
    assert_eq!(SM2_SIG_SIZE, 64);
}

/// from_bytes 尾部多余字节容忍（取前 N 字节语义，不校验精确长度）
#[test]
fn integrity_from_bytes_tolerates_trailing_bytes() {
    let rec = IntegrityRecord::new([0x5A; SM3_HASH_SIZE], Some([0x77; SM2_SIG_SIZE]));
    let mut padded = rec.to_bytes();
    padded.push(0);
    let r = IntegrityRecord::from_bytes(&padded).unwrap();
    assert_eq!(r.hash, rec.hash);
}
