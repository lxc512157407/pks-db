//! PKS-DB SecureRecord Codec 覆盖率测试
//!
//! 覆盖 is_secure_record / encode_record / decode_record 全分支。

use pks_db::storage::secure_record::{
    EncryptedBlob, SIG_NONE, SecureRecord, decode_record, encode_record, is_secure_record,
};

/// SecureRecord 魔数（8 字节）
const SECURE_MAGIC: &[u8; 8] = b"PKSRSEC\x00";
/// 文档用途常量：SecureRecord v2 版本号（保留供测试可读性，标注 allow 避免误删）
#[allow(dead_code)]
const SECURE_VERSION: u8 = 2;
/// v1 头部长度：magic(8) + version(1) + alg(1) + sig_alg(1) + provider_len(2) + cipher_len(4) + hash(32) + sig_len(4) = 53
const V1_HEADER_LEN: usize = 53;

/// 构造最小 v2 SecureRecord
fn make_v2_record() -> SecureRecord {
    SecureRecord {
        provider_id: "test".to_string(),
        encrypted: EncryptedBlob {
            alg: 1,
            ciphertext: b"cipherdata".to_vec(),
        },
        sm3_hash: [0xAAu8; 32],
        signature_alg: SIG_NONE,
        signature: vec![],
        sm9_user_id: b"user1".to_vec(),
        wrapped_dek: b"wrapdata".to_vec(),
        nonce: b"noncedata".to_vec(),
    }
}

// ==================== is_secure_record ====================

/// 空数据 → false
#[test]
fn is_secure_record_empty() {
    assert!(!is_secure_record(&[]));
}

/// 短于魔数长度 → false
#[test]
fn is_secure_record_too_short() {
    assert!(!is_secure_record(&[0x50, 0x4B, 0x53])); // "PKS" only 3 bytes
    assert!(!is_secure_record(&[
        0x50, 0x4B, 0x53, 0x52, 0x53, 0x45, 0x43
    ])); // "PKSRSEC" 7 bytes
}

/// 非魔数前缀 → false
#[test]
fn is_secure_record_wrong_magic() {
    assert!(!is_secure_record(b"NOTSECURE\x00"));
    assert!(!is_secure_record(b"XXXXXXXX"));
}

/// 正确魔数前缀 → true
#[test]
fn is_secure_record_valid_magic() {
    // 构造一个最小有效字节（魔数前缀 + 任意后续数据）
    let data = encode_record(&make_v2_record());
    assert!(is_secure_record(&data));

    // 精确长度
    assert!(is_secure_record(SECURE_MAGIC));
}

// ==================== encode_record ====================

/// 编码最小 v2 record 产生非空输出
#[test]
fn encode_record_produces_output() {
    let record = make_v2_record();
    let data = encode_record(&record);
    assert!(!data.is_empty());
    // 以魔数开头
    assert_eq!(&data[..SECURE_MAGIC.len()], SECURE_MAGIC.as_slice());
}

/// 编码后可以通过 is_secure_record
#[test]
fn encode_record_is_secure() {
    let data = encode_record(&make_v2_record());
    assert!(is_secure_record(&data));
}

/// 编码确定性（相同输入相同输出）
#[test]
fn encode_record_deterministic() {
    let record = make_v2_record();
    let a = encode_record(&record);
    let b = encode_record(&record);
    assert_eq!(a, b);
}

/// 不同输入编码不同
#[test]
fn encode_record_different_inputs() {
    let r1 = make_v2_record();
    let mut r2 = make_v2_record();
    r2.provider_id = "other".to_string();
    assert_ne!(encode_record(&r1), encode_record(&r2));
}

// ==================== decode_record v2 ====================

/// v2 roundtrip：编码 → 解码 → 字段一致
#[test]
fn decode_record_roundtrip_v2() {
    let original = make_v2_record();
    let data = encode_record(&original);
    let decoded = decode_record(&data).expect("v2 record 解码应成功");

    assert_eq!(decoded.provider_id, original.provider_id);
    assert_eq!(decoded.encrypted.alg, original.encrypted.alg);
    assert_eq!(decoded.encrypted.ciphertext, original.encrypted.ciphertext);
    assert_eq!(decoded.signature_alg, original.signature_alg);
    assert_eq!(decoded.signature, original.signature);
    assert_eq!(decoded.sm9_user_id, original.sm9_user_id);
    assert_eq!(decoded.wrapped_dek, original.wrapped_dek);
    assert_eq!(decoded.nonce, original.nonce);
}

/// 解码空数据 → None
#[test]
fn decode_record_empty() {
    assert!(decode_record(&[]).is_none());
}

/// 解码短于 V1_HEADER_LEN → None
#[test]
fn decode_record_too_short() {
    assert!(decode_record(&[0u8; V1_HEADER_LEN - 1]).is_none());
}

/// 解码非魔数前缀 → None
#[test]
fn decode_record_wrong_magic() {
    let mut data = vec![0u8; V1_HEADER_LEN];
    data[0] = 0xFF;
    assert!(decode_record(&data).is_none());
}

/// 解码未知版本 → None
#[test]
fn decode_record_unknown_version() {
    let record = make_v2_record();
    let mut data = encode_record(&record);
    // 版本字节在魔数后（offset 8）
    data[8] = 99; // 非法版本号
    assert!(decode_record(&data).is_none());
}

/// 解码截断数据（字段长度伪造导致越界）→ None
#[test]
fn decode_record_truncated_ciphertext() {
    let record = make_v2_record();
    let mut data = encode_record(&record);
    // 截断 ciphertext 部分
    data.truncate(data.len() - 5);
    assert!(decode_record(&data).is_none());
}

/// 解码数据长度精确匹配 → 成功
#[test]
fn decode_record_exact_length() {
    let data = encode_record(&make_v2_record());
    let decoded = decode_record(&data);
    assert!(decoded.is_some());
}

// ==================== decode_record v1 ====================

/// v1 格式：手动构造 v1 二进制数据（魔数 + 版本=1 + 字段）
#[test]
fn decode_record_v1_format() {
    // 手动构造 v1 格式：
    // [magic:8][version=1:1][alg:1][sig_alg:1][provider_len:2][cipher_len:4][hash:32][sig_len:4][provider...][cipher...][sig...]
    let provider = b"v1test";
    let cipher = b"v1cipher";
    let sig: &[u8] = &[];

    let mut data = Vec::new();
    data.extend_from_slice(b"PKSRSEC\x00"); // magic
    data.push(1u8); // version = 1
    data.push(1u8); // alg
    data.push(SIG_NONE); // sig_alg
    data.extend_from_slice(&(provider.len() as u16).to_le_bytes()); // provider_len
    data.extend_from_slice(&(cipher.len() as u32).to_le_bytes()); // cipher_len
    data.extend_from_slice(&[0xBBu8; 32]); // sm3_hash
    data.extend_from_slice(&(sig.len() as u32).to_le_bytes()); // sig_len
    data.extend_from_slice(provider);
    data.extend_from_slice(cipher);
    data.extend_from_slice(sig);

    let decoded = decode_record(&data).expect("v1 record 解码应成功");

    assert_eq!(decoded.provider_id, "v1test");
    assert_eq!(decoded.encrypted.ciphertext, b"v1cipher".to_vec());
    assert_eq!(decoded.sm3_hash, [0xBBu8; 32]);
    // v1 无 wrapped_dek/sm9_user_id/nonce
    assert!(decoded.wrapped_dek.is_empty());
    assert!(decoded.sm9_user_id.is_empty());
    assert!(decoded.nonce.is_empty());
}

/// v1 格式截断数据 → None
#[test]
fn decode_record_v1_truncated() {
    // 构造 v1 格式但截断（数据长度不等于 header + provider + cipher + sig）
    let mut data = Vec::new();
    data.extend_from_slice(b"PKSRSEC\x00"); // magic
    data.push(1u8); // version = 1
    data.push(1u8); // alg
    data.push(SIG_NONE); // sig_alg
    data.extend_from_slice(&(5u16).to_le_bytes()); // provider_len = 5
    data.extend_from_slice(&(10u32).to_le_bytes()); // cipher_len = 10
    data.extend_from_slice(&[0u8; 32]); // sm3_hash
    data.extend_from_slice(&(0u32).to_le_bytes()); // sig_len = 0
    // 只写部分 provider，故意截断
    data.extend_from_slice(b"AB"); // 只写 2 字节，声明了 5 字节

    assert!(decode_record(&data).is_none());
}
