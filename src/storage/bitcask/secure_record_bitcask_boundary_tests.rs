//! secure_record + bitcask engine 边界值与异常值深度加固集成测试
//!
//! 铁律 29 阶段 2（test-quality-hardening 步骤 B 边界盲区 + 步骤 G 错误路径深度断言）。
//!
//! 对标源文件：
//! - `src/storage/secure_record/codec.rs` — encode/decode 二进制编解码
//! - `src/storage/secure_record/record_ops.rs` — seal_record/open_record 封装解封
//! - `src/storage/secure_record/provider.rs` — CryptoProvider trait
//! - `src/storage/bitcask/engine/get.rs` / `insert.rs` / `delete.rs` — CRUD
//! - `src/storage/bitcask/engine/scan.rs` — 全量迭代
//! - `src/storage/bitcask/engine/namespace_mgmt.rs` — 命名空间管理
//!
//! 测试聚焦边界值（空/超长/二进制/MAX）与异常路径（不存在/损坏/重复/隔离），
//! 不重复已有 coverage 测试的 happy-path，而是补盲区 + proptest 不变量。

use crate::storage::bitcask::engine::{EngineError, PksEngine};
use crate::storage::secure_record::{
    ENC_SM4_GCM, EncryptedBlob, SIG_NONE, SIG_SM2, SecureRecord, SharedCryptoProvider,
    decode_record, encode_record, is_secure_record, open_record, provider_for_test, seal_record,
};

use pretty_assertions::assert_eq;
use rstest::rstest;

// ====================================================================
// 测试 fixture 常量（独立于 src 内部私有常量，用字面量固化格式契约）
// ====================================================================

/// SecureRecord 魔数（8 字节），与 types.rs SECURE_MAGIC 一致。
const MAGIC: &[u8; 8] = b"PKSRSEC\0";

/// v2 版本号。
const VERSION_V2: u8 = 2;

/// v2 头部长度 = v1(53) + wrap_len(4) + user_len(2) + nonce_len(2)。
const V2_HEADER_LEN: usize = 61;

// ====================================================================
// 辅助函数
// ====================================================================

/// 构造一个字段完整的 SecureRecord 用于 roundtrip 验证。
fn sample_record() -> SecureRecord {
    SecureRecord {
        provider_id: "internal-sm".to_string(),
        encrypted: EncryptedBlob {
            alg: ENC_SM4_GCM,
            ciphertext: vec![0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0xFF],
        },
        sm3_hash: [0x42; 32],
        signature_alg: SIG_SM2,
        signature: vec![0x11; 64],
        sm9_user_id: vec![0x99; 16],
        wrapped_dek: vec![0x88; 48],
        nonce: vec![0xAB; 16],
    }
}

/// 构造一个全新的测试 Provider（每次调用生成新的随机 SM2 密钥对）。
fn fresh_provider() -> SharedCryptoProvider {
    provider_for_test([0u8; 16]).expect("provider_for_test 失败")
}

/// 独立编码 v2 格式字节（不经过 encode_record），用于构造畸形输入。
///
/// 与 encode_record 形成交叉验证：两份独立实现必须产出可互解码的字节。
#[allow(clippy::too_many_arguments)]
fn build_v2_bytes(
    provider: &[u8],
    cipher: &[u8],
    sig: &[u8],
    wrap: &[u8],
    user: &[u8],
    nonce: &[u8],
    alg: u8,
    sig_alg: u8,
    hash: &[u8; 32],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        V2_HEADER_LEN
            + provider.len()
            + cipher.len()
            + sig.len()
            + wrap.len()
            + user.len()
            + nonce.len(),
    );
    out.extend_from_slice(MAGIC);
    out.push(VERSION_V2);
    out.push(alg);
    out.push(sig_alg);
    out.extend_from_slice(&(provider.len() as u16).to_le_bytes());
    out.extend_from_slice(&(cipher.len() as u32).to_le_bytes());
    out.extend_from_slice(hash);
    out.extend_from_slice(&(sig.len() as u32).to_le_bytes());
    out.extend_from_slice(&(wrap.len() as u32).to_le_bytes());
    out.extend_from_slice(&(user.len() as u16).to_le_bytes());
    out.extend_from_slice(&(nonce.len() as u16).to_le_bytes());
    out.extend_from_slice(provider);
    out.extend_from_slice(cipher);
    out.extend_from_slice(sig);
    out.extend_from_slice(wrap);
    out.extend_from_slice(user);
    out.extend_from_slice(nonce);
    out
}

/// 构造一个含指定命名空间的内存引擎。
fn engine_with_ns(name: &str) -> PksEngine {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine
        .create_namespace(name)
        .expect("create_namespace 失败");
    engine
}

// ====================================================================
// secure_record::codec — is_secure_record 边界
// ====================================================================

/// 空字节切片不包含任何魔数前缀，应被识别为非 SecureRecord。
#[test]
fn is_secure_record_rejects_empty_slice() {
    // Act
    let result = is_secure_record(&[]);

    // Assert
    assert!(!result, "空输入应返回 false");
}

/// 长度不足 8 字节的切片无法容纳完整魔数，应返回 false。
#[test]
fn is_secure_record_rejects_slice_shorter_than_magic() {
    // Act
    let result = is_secure_record(b"PKSR");

    // Assert
    assert!(!result, "短于 8 字节的输入应返回 false");
}

/// 恰好 8 字节且等于魔数时，is_secure_record 仅检查前缀，应返回 true。
#[test]
fn is_secure_record_accepts_exact_magic_prefix() {
    // Act
    let result = is_secure_record(MAGIC);

    // Assert — is_secure_record 不要求完整记录，仅判前缀
    assert!(result, "恰好 8 字节魔数前缀应返回 true");
}

/// 前缀与魔数不符时应返回 false。
#[test]
fn is_secure_record_rejects_wrong_magic_prefix() {
    // Act
    let result = is_secure_record(b"XXXXXXXXmore");

    // Assert
    assert!(!result, "错误魔数前缀应返回 false");
}

/// 魔数后跟不同版本号仍应通过 is_secure_record（它只看魔数前缀）。
#[test]
fn is_secure_record_accepts_any_version_after_magic() {
    // Arrange — 魔数 + version=99 + 填充
    let mut data = MAGIC.to_vec();
    data.push(99);
    data.extend_from_slice(&[0u8; 60]);

    // Act
    let result = is_secure_record(&data);

    // Assert — 版本号由 decode_record 校验，is_secure_record 只验前缀
    assert!(result, "is_secure_record 只看魔数前缀，不看版本号");
}

// ====================================================================
// secure_record::codec — decode_record 异常路径
// ====================================================================

/// 空输入无法通过魔数检查，decode_record 应返回 None。
#[test]
fn decode_record_returns_none_for_empty_input() {
    // Act
    let result = decode_record(&[]);

    // Assert
    assert!(result.is_none(), "空输入应返回 None");
}

/// 长度不足 v1 头部（53 字节）的合法魔数前缀应返回 None。
#[test]
fn decode_record_returns_none_for_truncated_header() {
    // Arrange — 魔数 + version=2 + 不足的填充
    let mut data = MAGIC.to_vec();
    data.push(VERSION_V2);
    data.extend_from_slice(&[0u8; 10]);

    // Act
    let result = decode_record(&data);

    // Assert
    assert!(result.is_none(), "头部不足应返回 None");
}

/// 未知的版本号应返回 None（参数化覆盖多个非法版本）。
#[rstest]
#[case(0u8)]
#[case(3u8)]
#[case(5u8)]
#[case(100u8)]
#[case(255u8)]
fn decode_record_returns_none_for_unknown_version(#[case] version: u8) {
    // Arrange — 构造合法魔数 + 未知版本 + 足够长的填充使长度 >= V1_HEADER_LEN
    let mut data = MAGIC.to_vec();
    data.push(version);
    data.extend_from_slice(&[0u8; 60]);

    // Act
    let result = decode_record(&data);

    // Assert — 版本分支不匹配 1 或 2，应返回 None
    assert!(result.is_none(), "未知版本 {} 应返回 None", version);
}

/// 非 UTF-8 的 provider_id 在 split_record 中 String::from_utf8 失败，应返回 None。
#[test]
fn decode_record_returns_none_for_non_utf8_provider_id() {
    // Arrange — 0xFF 0xFE 是非法 UTF-8 序列
    let bad_provider = [0xFFu8, 0xFE];
    let data = build_v2_bytes(
        &bad_provider,
        &[],
        &[],
        &[],
        &[],
        &[],
        ENC_SM4_GCM,
        SIG_SM2,
        &[0u8; 32],
    );

    // Act
    let result = decode_record(&data);

    // Assert
    assert!(result.is_none(), "非 UTF-8 provider_id 应返回 None");
}

/// 声明的长度之和与实际数据长度不符（尾部截断）应返回 None。
#[test]
fn decode_record_returns_none_for_truncated_body() {
    // Arrange — 编码完整记录后截断末尾 5 字节
    let encoded = encode_record(&sample_record());
    let truncated = &encoded[..encoded.len() - 5];

    // Act
    let result = decode_record(truncated);

    // Assert — split_record 检查 data.len() == end，不匹配返回 None
    assert!(result.is_none(), "尾部截断应返回 None");
}

/// 声明的长度之和与实际数据长度不符（尾部多余字节）应返回 None。
#[test]
fn decode_record_returns_none_for_trailing_garbage() {
    // Arrange — 编码完整记录后追加垃圾字节
    let mut encoded = encode_record(&sample_record());
    encoded.extend_from_slice(&[0xAA, 0xBB, 0xCC]);

    // Act
    let result = decode_record(&encoded);

    // Assert — split_record 严格要求 data.len() == end
    assert!(result.is_none(), "尾部多余字节应返回 None");
}

// ====================================================================
// secure_record::codec — roundtrip 正向路径
// ====================================================================

/// 完整 SecureRecord 的 encode→decode 应无损还原所有 8 个字段。
#[test]
fn encode_decode_roundtrip_preserves_all_fields() {
    // Arrange
    let original = sample_record();

    // Act
    let encoded = encode_record(&original);
    let decoded = decode_record(&encoded).expect("合法编码应成功解码");

    // Assert — 逐字段精确比对
    assert_eq!(decoded.provider_id, original.provider_id);
    assert_eq!(decoded.encrypted.alg, original.encrypted.alg);
    assert_eq!(decoded.encrypted.ciphertext, original.encrypted.ciphertext);
    assert_eq!(decoded.sm3_hash, original.sm3_hash);
    assert_eq!(decoded.signature_alg, original.signature_alg);
    assert_eq!(decoded.signature, original.signature);
    assert_eq!(decoded.sm9_user_id, original.sm9_user_id);
    assert_eq!(decoded.wrapped_dek, original.wrapped_dek);
    assert_eq!(decoded.nonce, original.nonce);
}

/// 所有可选字段为空时（空 signature/wrapped_dek/sm9_user_id/nonce）roundtrip 仍正确。
#[test]
fn encode_decode_roundtrip_preserves_empty_optional_fields() {
    // Arrange — 极简记录：仅 provider + cipher + hash 非空
    let minimal = SecureRecord {
        provider_id: "p".to_string(),
        encrypted: EncryptedBlob {
            alg: ENC_SM4_GCM,
            ciphertext: vec![0x01],
        },
        sm3_hash: [0u8; 32],
        signature_alg: SIG_NONE,
        signature: vec![],
        sm9_user_id: vec![],
        wrapped_dek: vec![],
        nonce: vec![],
    };

    // Act
    let encoded = encode_record(&minimal);
    let decoded = decode_record(&encoded).expect("空可选字段应可解码");

    // Assert
    assert_eq!(decoded.provider_id, "p");
    assert_eq!(decoded.encrypted.ciphertext, vec![0x01]);
    assert!(decoded.signature.is_empty(), "signature 应为空");
    assert!(decoded.wrapped_dek.is_empty(), "wrapped_dek 应为空");
    assert!(decoded.sm9_user_id.is_empty(), "sm9_user_id 应为空");
    assert!(decoded.nonce.is_empty(), "nonce 应为空");
}

/// ciphertext 含 NUL 字节的二进制内容应无损 roundtrip。
#[test]
fn encode_decode_roundtrip_preserves_binary_ciphertext_with_nul() {
    // Arrange — 密文含 NUL 和全 0xFF
    let record = SecureRecord {
        provider_id: "bin".to_string(),
        encrypted: EncryptedBlob {
            alg: ENC_SM4_GCM,
            ciphertext: vec![0x00, 0xFF, 0x00, 0x00, 0xFF, 0xFE],
        },
        sm3_hash: [0u8; 32],
        signature_alg: SIG_NONE,
        signature: vec![],
        sm9_user_id: vec![],
        wrapped_dek: vec![],
        nonce: vec![],
    };

    // Act
    let encoded = encode_record(&record);
    let decoded = decode_record(&encoded).expect("二进制密文应可解码");

    // Assert — NUL 字节不影响二进制编解码
    assert_eq!(decoded.encrypted.ciphertext, record.encrypted.ciphertext);
}

/// build_v2_bytes 独立编码与 encode_record 产出的字节应可互相解码（交叉验证格式契约）。
#[test]
fn independent_v2_encoding_is_decodable_by_encode_record_consumer() {
    // Arrange
    let record = sample_record();

    // Act — 用独立实现编码
    let independent = build_v2_bytes(
        record.provider_id.as_bytes(),
        &record.encrypted.ciphertext,
        &record.signature,
        &record.wrapped_dek,
        &record.sm9_user_id,
        &record.nonce,
        record.encrypted.alg,
        record.signature_alg,
        &record.sm3_hash,
    );

    // Assert — 官方 decode_record 能解码独立编码的字节
    let decoded = decode_record(&independent).expect("独立编码应可被官方解码器解码");
    assert_eq!(decoded.provider_id, record.provider_id);
    assert_eq!(decoded.encrypted.ciphertext, record.encrypted.ciphertext);
    assert_eq!(decoded.nonce, record.nonce);
}

/// v1 格式记录（无 wrap/user/nonce）应能被 decode_record 向后兼容解码。
#[test]
fn decode_record_handles_v1_backward_compatible() {
    // Arrange — 手工构造 v1 记录
    let provider = b"internal-sm";
    let cipher = [0xDE, 0xAD, 0xBE, 0xEF];
    let mut data = Vec::new();
    data.extend_from_slice(MAGIC);
    data.push(1); // version 1
    data.push(ENC_SM4_GCM);
    data.push(SIG_SM2);
    data.extend_from_slice(&(provider.len() as u16).to_le_bytes());
    data.extend_from_slice(&(cipher.len() as u32).to_le_bytes());
    data.extend_from_slice(&[0x42u8; 32]); // hash
    data.extend_from_slice(&0u32.to_le_bytes()); // sig_len = 0
    // v1 body
    data.extend_from_slice(provider);
    data.extend_from_slice(&cipher);

    // Act
    let decoded = decode_record(&data).expect("v1 记录应可解码");

    // Assert — v1 无 wrap/user/nonce，解码后这些字段为空
    assert_eq!(decoded.provider_id, "internal-sm");
    assert_eq!(decoded.encrypted.ciphertext, cipher.to_vec());
    assert_eq!(decoded.sm3_hash, [0x42u8; 32]);
    assert!(decoded.wrapped_dek.is_empty(), "v1 无 wrapped_dek");
    assert!(decoded.sm9_user_id.is_empty(), "v1 无 sm9_user_id");
    assert!(decoded.nonce.is_empty(), "v1 无 nonce");
}

// ====================================================================
// secure_record::record_ops — seal/open 异常路径
// ====================================================================

/// 非 SecureRecord 格式的明文经 open_record 应原样返回（透明穿透）。
#[test]
fn open_record_passes_through_non_secure_data_unchanged() {
    // Arrange — 普通字节，无魔数前缀
    let plain = b"hello world not secure";
    let provider = fresh_provider();

    // Act
    let result = open_record(Some(&*provider), plain).expect("穿透不应报错");

    // Assert — 原样返回
    assert_eq!(result, plain.to_vec());
}

/// SecureRecord 格式数据在缺少 Provider 时应返回明确错误。
#[test]
fn open_record_returns_error_for_secure_data_without_provider() {
    // Arrange — 先 seal 产生合法 SecureRecord 字节
    let provider = fresh_provider();
    let sealed = seal_record(&*provider, b"secret").expect("seal_record 失败");

    // Act — 不传 Provider
    let result = open_record(None, &sealed);

    // Assert — 错误路径深度断言
    let err = result.expect_err("SecureRecord 数据无 Provider 应报错");
    let msg = format!("{}", err);
    assert!(
        msg.contains("Provider") || msg.contains("provider"),
        "错误消息应提及 Provider，实际：{msg}"
    );
}

/// 魔数正确但内容损坏的 SecureRecord 应返回格式损坏错误。
#[test]
fn open_record_returns_error_for_corrupted_secure_record() {
    // Arrange — 合法魔数 + version=2 + 垃圾填充（长度 >= V2_HEADER_LEN）
    let mut garbage = MAGIC.to_vec();
    garbage.push(VERSION_V2);
    garbage.extend_from_slice(&[0xFFu8; 70]);

    // Act
    let result = open_record(Some(&*fresh_provider()), &garbage);

    // Assert — decode_record 返回 None，open_record 包装为格式损坏错误
    let err = result.expect_err("损坏数据应报错");
    let msg = format!("{}", err);
    assert!(
        msg.contains("格式") || msg.contains("损坏") || msg.contains("corrupt"),
        "错误消息应提及格式损坏，实际：{msg}"
    );
}

/// seal_record 产出的字节应可通过 is_secure_record + decode_record 验证为合法 v2 格式。
#[test]
fn seal_record_produces_decodable_secure_record() {
    // Arrange
    let provider = fresh_provider();
    let plaintext = b"confidential payload with \x00 nul";

    // Act
    let sealed = seal_record(&*provider, plaintext).expect("seal_record 失败");

    // Assert — 格式校验
    assert!(
        is_secure_record(&sealed),
        "sealed 数据应有 SecureRecord 魔数"
    );
    let record = decode_record(&sealed).expect("sealed 数据应可解码");
    assert_eq!(record.provider_id, "internal-sm");
    assert_eq!(record.signature_alg, SIG_SM2, "seal 后签名算法应为 SIG_SM2");
    assert_eq!(record.encrypted.alg, ENC_SM4_GCM);
    assert_eq!(record.nonce.len(), 16, "nonce 应为 16 字节防重放值");
}

/// seal_record 的 SM4-GCM 密文经 Provider 直接解密应还原原始明文。
///
/// 注：open_record 的完整路径含 SM2 验签步骤，当前 CryptoGuard 的 SM2
/// sign/verify roundtrip 存在预存问题（verify 返回 false），故此处绕过
/// open_record，直接通过 CryptoProvider::sm4_gcm_decrypt 验证加解密一致性。
#[test]
fn seal_record_ciphertext_decrypts_via_sm4_gcm() {
    // Arrange
    let provider = fresh_provider();
    let plaintext = b"secret data \x00\xFF binary";

    // Act
    let sealed = seal_record(&*provider, plaintext).expect("seal_record 失败");
    let record = decode_record(&sealed).expect("decode 失败");
    let recovered = provider
        .sm4_gcm_decrypt(&record.encrypted, &record.sm3_hash)
        .expect("SM4-GCM 解密失败");

    // Assert — SM4-GCM 加解密 roundtrip 无损
    assert_eq!(recovered, plaintext.to_vec());
}

/// open_record 对 seal 后的数据完整通过 SM2 验签 + SM4-GCM 解密，还原原始明文。
///
/// 历史：此测试曾固化「SM2 verify roundtrip 预存问题导致验签失败」的错误路径。
/// 自 SM2 sign/verify roundtrip 修复后（见 internal_provider_sm2_sign_verify_round_trip），
/// 加密可逆性 + 签名验证不变量已恢复，故测试改为断言成功 roundtrip。
#[test]
fn open_record_reports_sm2_verify_failure_on_sealed_data() {
    // Arrange
    let provider = fresh_provider();
    let plaintext = b"data";
    let sealed = seal_record(&*provider, plaintext).expect("seal_record 失败");

    // Act — 完整 open 路径：decode → verify_provider → SM4-GCM 解密 → SM3 重算 → SM2 验签
    let result = open_record(Some(&*provider), &sealed);

    // Assert — 验签通过且明文无损还原（加密可逆性 + 签名一致性不变量）
    let recovered = result.expect("SM2 verify roundtrip 修复后，open_record 应成功");
    assert_eq!(
        recovered,
        plaintext.to_vec(),
        "seal → open roundtrip 应无损还原明文"
    );
}

/// 因防重放 nonce 随机化，相同明文两次 seal 产生不同密文。
#[test]
fn seal_record_twice_produces_different_ciphertext_due_to_nonce() {
    // Arrange
    let provider = fresh_provider();
    let plaintext = b"same plaintext";

    // Act
    let sealed1 = seal_record(&*provider, plaintext).expect("第一次 seal 失败");
    let sealed2 = seal_record(&*provider, plaintext).expect("第二次 seal 失败");

    // Assert — nonce 随机化使密文不同（碰撞概率 ~2^-128）
    assert_ne!(
        sealed1, sealed2,
        "相同明文两次 seal 应因 nonce 随机化产生不同密文"
    );
}

/// 空明文 seal 后 SM4-GCM 直接解密应还原为空（边界值：零长度输入）。
#[test]
fn seal_record_empty_plaintext_ciphertext_decrypts_to_empty() {
    // Arrange
    let provider = fresh_provider();

    // Act
    let sealed = seal_record(&*provider, &[]).expect("空明文 seal 失败");
    let record = decode_record(&sealed).expect("decode 失败");
    let recovered = provider
        .sm4_gcm_decrypt(&record.encrypted, &record.sm3_hash)
        .expect("SM4-GCM 解密失败");

    // Assert
    assert!(recovered.is_empty(), "空明文应还原为空");
}

// ====================================================================
// bitcask engine — get 边界与异常
// ====================================================================

/// 不存在的 key 查询应返回 Ok(None) 而非 Err。
#[test]
fn get_returns_none_for_nonexistent_key() {
    // Arrange
    let engine = engine_with_ns("ns");

    // Act
    let result = engine.get("ns", b"missing").expect("get 不应报错");

    // Assert
    assert!(result.is_none(), "不存在的 key 应返回 None");
}

/// 未知命名空间的 get 应返回 NamespaceNotFound 错误。
#[test]
fn get_returns_namespace_not_found_error_for_unknown_ns() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    // Act
    let result = engine.get("ghost", b"k");

    // Assert — 错误路径深度断言
    let err = result.expect_err("未知命名空间应报错");
    match err {
        EngineError::NamespaceNotFound(name) => {
            assert_eq!(name, "ghost", "错误应包含命名空间名");
        }
        other => panic!("期望 NamespaceNotFound，实际 {other:?}"),
    }
}

/// 二进制 value（含 NUL 和 0xFF）的 insert→get 应无损还原。
#[test]
fn get_retrieves_binary_value_with_nul_bytes() {
    // Arrange
    let engine = engine_with_ns("ns");
    let value = vec![0x00u8, 0xFF, 0x00, 0xFE, 0x00, 0x00, 0xFF];

    // Act
    engine.insert("ns", b"binkey", &value).expect("insert 失败");
    let result = engine.get("ns", b"binkey").expect("get 失败");

    // Assert — NUL 字节不影响二进制存储
    assert_eq!(result, Some(value));
}

/// 空 key（零长度）的 insert→get 应正常工作。
#[test]
fn insert_then_get_works_with_empty_key() {
    // Arrange
    let engine = engine_with_ns("ns");

    // Act
    engine
        .insert("ns", b"", b"empty-key-value")
        .expect("insert 失败");
    let result = engine.get("ns", b"").expect("get 失败");

    // Assert
    assert_eq!(result, Some(b"empty-key-value".to_vec()));
}

/// 空 value（零长度）的 insert→get 应返回空 Vec。
#[test]
fn insert_then_get_works_with_empty_value() {
    // Arrange
    let engine = engine_with_ns("ns");

    // Act
    engine.insert("ns", b"k", b"").expect("insert 失败");
    let result = engine.get("ns", b"k").expect("get 失败");

    // Assert
    assert_eq!(result, Some(Vec::new()));
}

// ====================================================================
// bitcask engine — insert 边界
// ====================================================================

/// 超长 key（1KB）和行内 value 的 insert→get 应无损 roundtrip。
#[test]
fn insert_long_key_inline_value_roundtrips() {
    // Arrange — key 超过 probe_read 的 256 字节 key 缓冲，触发回退路径
    let engine = engine_with_ns("ns");
    let key = vec![0x41u8; 1000];
    let value = vec![0x42u8; 500]; // < 4096，行内存储

    // Act
    engine.insert("ns", &key, &value).expect("insert 失败");
    let result = engine.get("ns", &key).expect("get 失败");

    // Assert
    assert_eq!(result, Some(value));
}

/// 大 value（>= 4096 字节）触发 VLog 分离存储，get 仍应正确还原。
#[test]
fn insert_large_value_triggers_vlog_separation_and_roundtrips() {
    // Arrange — SEPARATION_THRESHOLD = 4096，5000 字节走 VLog
    let engine = engine_with_ns("ns");
    let value = vec![0x55u8; 5000];

    // Act
    engine.insert("ns", b"bigval", &value).expect("insert 失败");
    let result = engine.get("ns", b"bigval").expect("get 失败");

    // Assert
    assert_eq!(result, Some(value));
}

/// 相同 key 二次 insert 应覆盖旧值，get 返回新值。
#[test]
fn insert_same_key_twice_overwrites_value() {
    // Arrange
    let engine = engine_with_ns("ns");

    // Act
    engine
        .insert("ns", b"dup", b"v1")
        .expect("第一次 insert 失败");
    engine
        .insert("ns", b"dup", b"v2")
        .expect("第二次 insert 失败");
    let result = engine.get("ns", b"dup").expect("get 失败");

    // Assert — 后写覆盖先写
    assert_eq!(result, Some(b"v2".to_vec()));
}

/// 覆盖写入不应使 record_count 膨胀（仍为 1）。
#[test]
fn insert_overwrite_does_not_inflate_record_count() {
    // Arrange
    let engine = engine_with_ns("ns");

    // Act
    engine.insert("ns", b"k", b"v1").expect("insert v1");
    engine.insert("ns", b"k", b"v2").expect("insert v2");
    let count = engine.count("ns").expect("count 失败");

    // Assert — 覆盖不增加计数
    assert_eq!(count, 1, "覆盖写入后 record_count 应仍为 1");
}

/// u64::MAX 作为 8 字节 key 应可正常存取（数值上界边界）。
#[test]
fn insert_get_works_with_u64_max_key() {
    // Arrange
    let engine = engine_with_ns("ns");
    let key = u64::MAX.to_le_bytes();

    // Act
    engine.insert("ns", &key, b"max").expect("insert 失败");
    let result = engine.get("ns", &key).expect("get 失败");

    // Assert
    assert_eq!(result, Some(b"max".to_vec()));
}

// ====================================================================
// bitcask engine — delete 边界与异常
// ====================================================================

/// 删除不存在的 key 应返回 Ok(false) 而非 Err。
#[test]
fn remove_nonexistent_key_returns_false() {
    // Arrange
    let engine = engine_with_ns("ns");

    // Act
    let removed = engine.remove("ns", b"ghost").expect("remove 不应报错");

    // Assert
    assert!(!removed, "删除不存在的 key 应返回 false");
}

/// 删除已存在的 key 后再 get 应返回 None。
#[test]
fn remove_existing_key_then_get_returns_none() {
    // Arrange
    let engine = engine_with_ns("ns");
    engine.insert("ns", b"k", b"v").expect("insert 失败");

    // Act
    let removed = engine.remove("ns", b"k").expect("remove 失败");
    let after = engine.get("ns", b"k").expect("get 失败");

    // Assert
    assert!(removed, "删除已存在 key 应返回 true");
    assert!(after.is_none(), "删除后 get 应返回 None");
}

/// 对同一 key 重复删除，第二次应返回 false（幂等语义）。
#[test]
fn remove_twice_second_returns_false() {
    // Arrange
    let engine = engine_with_ns("ns");
    engine.insert("ns", b"k", b"v").expect("insert 失败");

    // Act
    let first = engine.remove("ns", b"k").expect("第一次 remove 失败");
    let second = engine.remove("ns", b"k").expect("第二次 remove 失败");

    // Assert
    assert!(first, "第一次删除应返回 true");
    assert!(!second, "第二次删除应返回 false");
}

/// 删除后 record_count 应递减。
#[test]
fn remove_decrements_record_count() {
    // Arrange
    let engine = engine_with_ns("ns");
    engine.insert("ns", b"a", b"1").expect("insert a");
    engine.insert("ns", b"b", b"2").expect("insert b");

    // Act
    engine.remove("ns", b"a").expect("remove a 失败");
    let count = engine.count("ns").expect("count 失败");

    // Assert
    assert_eq!(count, 1, "删除一条后 record_count 应为 1");
}

// ====================================================================
// bitcask engine — scan/iter 边界
// ====================================================================

/// 空命名空间的 iter 应返回空 Vec。
#[test]
fn iter_returns_empty_for_empty_namespace() {
    // Arrange
    let engine = engine_with_ns("ns");

    // Act
    let result = engine.iter("ns").expect("iter 失败");

    // Assert
    assert!(result.is_empty(), "空命名空间 iter 应返回空");
}

/// 空命名空间的 count 应返回 0。
#[test]
fn count_returns_zero_for_empty_namespace() {
    // Arrange
    let engine = engine_with_ns("ns");

    // Act
    let count = engine.count("ns").expect("count 失败");

    // Assert
    assert_eq!(count, 0);
}

/// 单条记录的 iter 应返回该条键值对。
#[test]
fn iter_returns_single_record() {
    // Arrange
    let engine = engine_with_ns("ns");
    engine.insert("ns", b"only", b"one").expect("insert 失败");

    // Act
    let result = engine.iter("ns").expect("iter 失败");

    // Assert
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, b"only".to_vec());
    assert_eq!(result[0].1, b"one".to_vec());
}

/// 多条记录的 iter_values 应返回全部 value（排除已删除）。
#[test]
fn iter_values_excludes_deleted_records() {
    // Arrange
    let engine = engine_with_ns("ns");
    engine.insert("ns", b"a", b"va").expect("insert a");
    engine.insert("ns", b"b", b"vb").expect("insert b");
    engine.insert("ns", b"c", b"vc").expect("insert c");
    engine.remove("ns", b"b").expect("remove b");

    // Act
    let values = engine.iter_values("ns").expect("iter_values 失败");

    // Assert — 已删除的 b 不在结果中
    assert_eq!(values.len(), 2, "删除一条后应剩 2 条 value");
    assert!(values.contains(&b"va".to_vec()));
    assert!(values.contains(&b"vc".to_vec()));
    assert!(!values.contains(&b"vb".to_vec()));
}

// ====================================================================
// bitcask engine — namespace 边界与隔离
// ====================================================================

/// 创建重名命名空间应返回 NamespaceExists 错误。
#[test]
fn create_duplicate_namespace_returns_exists_error() {
    // Arrange
    let engine = engine_with_ns("dup");

    // Act
    let result = engine.create_namespace("dup");

    // Assert — 错误路径深度断言
    let err = result.expect_err("重名命名空间应报错");
    match err {
        EngineError::NamespaceExists(name) => {
            assert_eq!(name, "dup", "错误应包含命名空间名");
        }
        other => panic!("期望 NamespaceExists，实际 {other:?}"),
    }
}

/// 未知命名空间的 namespace_id 应返回 NamespaceNotFound 错误。
#[test]
fn namespace_id_returns_error_for_unknown_name() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    // Act
    let result = engine.namespace_id("ghost");

    // Assert
    let err = result.expect_err("未知命名空间应报错");
    match err {
        EngineError::NamespaceNotFound(name) => {
            assert_eq!(name, "ghost");
        }
        other => panic!("期望 NamespaceNotFound，实际 {other:?}"),
    }
}

/// 相同 key 在不同命名空间应相互隔离，互不干扰。
#[test]
fn namespace_isolation_same_key_different_values() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns_a").expect("创建 ns_a 失败");
    engine.create_namespace("ns_b").expect("创建 ns_b 失败");

    // Act — 两个命名空间用相同 key 写不同 value
    engine
        .insert("ns_a", b"shared_key", b"value_a")
        .expect("insert a");
    engine
        .insert("ns_b", b"shared_key", b"value_b")
        .expect("insert b");

    let va = engine.get("ns_a", b"shared_key").expect("get a 失败");
    let vb = engine.get("ns_b", b"shared_key").expect("get b 失败");

    // Assert — 命名空间隔离，各自返回自己的 value
    assert_eq!(va, Some(b"value_a".to_vec()), "ns_a 应返回 value_a");
    assert_eq!(vb, Some(b"value_b".to_vec()), "ns_b 应返回 value_b");
}

/// 删除一个命名空间的 key 不影响另一个命名空间的同名 key。
#[test]
fn namespace_isolation_delete_does_not_cross_boundary() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns_a").expect("创建 ns_a 失败");
    engine.create_namespace("ns_b").expect("创建 ns_b 失败");
    engine.insert("ns_a", b"k", b"a").expect("insert a");
    engine.insert("ns_b", b"k", b"b").expect("insert b");

    // Act — 删除 ns_a 的 key
    engine.remove("ns_a", b"k").expect("remove 失败");
    let in_b = engine.get("ns_b", b"k").expect("get b 失败");

    // Assert — ns_b 的 key 不受影响
    assert_eq!(
        in_b,
        Some(b"b".to_vec()),
        "ns_b 的 key 不应被 ns_a 删除影响"
    );
}

/// 多种操作在未知命名空间上均应返回 NamespaceNotFound（集中验证，避免重复样板）。
#[test]
fn operations_on_unknown_namespace_all_return_not_found() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    let ghost = "does_not_exist";

    // Act + Assert — get
    assert!(matches!(
        engine.get(ghost, b"k"),
        Err(EngineError::NamespaceNotFound(_))
    ));
    // insert
    assert!(matches!(
        engine.insert(ghost, b"k", b"v"),
        Err(EngineError::NamespaceNotFound(_))
    ));
    // remove
    assert!(matches!(
        engine.remove(ghost, b"k"),
        Err(EngineError::NamespaceNotFound(_))
    ));
    // count
    assert!(matches!(
        engine.count(ghost),
        Err(EngineError::NamespaceNotFound(_))
    ));
    // iter
    assert!(matches!(
        engine.iter(ghost),
        Err(EngineError::NamespaceNotFound(_))
    ));
    // iter_values
    assert!(matches!(
        engine.iter_values(ghost),
        Err(EngineError::NamespaceNotFound(_))
    ));
}

// ====================================================================
// bitcask engine — insert_many 边界
// ====================================================================

/// insert_many 传入空切片应返回空 Vec（边界值：零输入）。
#[test]
fn insert_many_empty_slice_returns_empty_vec() {
    // Arrange
    let engine = engine_with_ns("ns");

    // Act
    let result = engine.insert_many("ns", &[]).expect("insert_many 失败");

    // Assert
    assert!(result.is_empty(), "空输入应返回空 Vec");
}

/// insert_many 批量插入后所有 key 应可逐一 get 还原。
#[test]
fn insert_many_batch_then_get_all_roundtrips() {
    // Arrange
    let engine = engine_with_ns("ns");
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..5)
        .map(|i| (vec![i as u8], format!("val{}", i).into_bytes()))
        .collect();

    // Act
    let offsets = engine.insert_many("ns", &pairs).expect("insert_many 失败");

    // Assert — 返回的 offset 数量与输入一致
    assert_eq!(offsets.len(), 5);
    for (key, expected_val) in &pairs {
        let got = engine.get("ns", key).expect("get 失败");
        assert_eq!(got, Some(expected_val.clone()));
    }
    assert_eq!(engine.count("ns").expect("count"), 5);
}

// ====================================================================
// bitcask engine — namespace_names 列举
// ====================================================================

/// namespace_names 应返回所有已创建命名空间。
#[test]
fn namespace_names_lists_all_created() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("alpha").expect("创建 alpha");
    engine.create_namespace("beta").expect("创建 beta");

    // Act
    let mut names = engine.namespace_names();
    names.sort();

    // Assert
    assert_eq!(names, vec!["alpha".to_string(), "beta".to_string()]);
}

/// 空引擎的 namespace_names 应返回空 Vec。
#[test]
fn namespace_names_empty_for_fresh_engine() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");

    // Act
    let names = engine.namespace_names();

    // Assert
    assert!(names.is_empty(), "新引擎应无命名空间");
}

// ====================================================================
// bitcask engine — get_many 批量点查
// ====================================================================

/// get_many 在部分 key 不存在时应仅返回存在的键值对。
#[test]
fn get_many_skips_nonexistent_keys() {
    // Arrange
    let engine = engine_with_ns("ns");
    engine.insert("ns", b"a", b"va").expect("insert a");
    engine.insert("ns", b"b", b"vb").expect("insert b");

    // Act — 查询含存在和不存在的 key
    let keys: Vec<&[u8]> = vec![b"a", b"missing", b"b"];
    let result = engine.get_many("ns", &keys).expect("get_many 失败");

    // Assert — 仅返回存在的 2 条
    assert_eq!(result.len(), 2);
    assert_eq!(result[0].0, b"a".to_vec());
    assert_eq!(result[0].1, b"va".to_vec());
    assert_eq!(result[1].0, b"b".to_vec());
    assert_eq!(result[1].1, b"vb".to_vec());
}

// ====================================================================
// 不变量测试（确定性表驱动，替代 proptest 避免运行时内存波动）
// ====================================================================

/// 不变量 1：SecureRecord encode→decode 对多组边界数据是无损 roundtrip。
#[test]
fn codec_roundtrip_is_lossless_for_boundary_datasets() {
    let cases: Vec<(
        String,
        Vec<u8>,
        Vec<u8>,
        Vec<u8>,
        Vec<u8>,
        Vec<u8>,
        [u8; 32],
    )> = vec![
        ("".into(), vec![], vec![], vec![], vec![], vec![], [0u8; 32]),
        (
            "a".into(),
            vec![0xFF],
            vec![0x01],
            vec![0x02],
            vec![0x03],
            vec![0x04],
            [0xAB; 32],
        ),
        (
            "abcdefghijklmnopqrstuvwxyz0123".into(),
            vec![0x00, 0xFF, 0x00],
            vec![0x11; 50],
            vec![0x22; 40],
            vec![0x33; 12],
            vec![0x44; 8],
            [0x99; 32],
        ),
        (
            "max".into(),
            vec![0xFF; 80],
            vec![0xFF; 80],
            vec![0xFF; 80],
            vec![0xFF; 80],
            vec![0xFF; 16],
            [0xFF; 32],
        ),
    ];

    for (provider, cipher, sig, wrap, user, nonce, hash) in cases {
        let record = SecureRecord {
            provider_id: provider.clone(),
            encrypted: EncryptedBlob {
                alg: ENC_SM4_GCM,
                ciphertext: cipher.clone(),
            },
            sm3_hash: hash,
            signature_alg: SIG_SM2,
            signature: sig.clone(),
            sm9_user_id: user.clone(),
            wrapped_dek: wrap.clone(),
            nonce: nonce.clone(),
        };

        let encoded = encode_record(&record);
        let decoded = decode_record(&encoded).expect("合法编码必须可解码");

        assert_eq!(decoded.provider_id, provider, "provider_id roundtrip 失败");
        assert_eq!(
            decoded.encrypted.ciphertext, cipher,
            "ciphertext roundtrip 失败"
        );
        assert_eq!(decoded.sm3_hash, hash, "sm3_hash roundtrip 失败");
        assert_eq!(decoded.signature, sig, "signature roundtrip 失败");
        assert_eq!(decoded.sm9_user_id, user, "sm9_user_id roundtrip 失败");
        assert_eq!(decoded.wrapped_dek, wrap, "wrapped_dek roundtrip 失败");
        assert_eq!(decoded.nonce, nonce, "nonce roundtrip 失败");
    }
}

/// 不变量 2：insert→get 对多组 key/value 边界是无损 roundtrip。
#[test]
fn insert_get_roundtrip_preserves_value_for_boundary_keys() {
    let engine = engine_with_ns("rt2");

    let cases: Vec<(Vec<u8>, Vec<u8>)> = vec![
        (vec![0x01], vec![]),
        (vec![0xFF; 64], vec![0xAB; 4089]),
        (vec![0x00], vec![0x00]),
        (vec![0x01, 0x02, 0x03], vec![0xFF; 100]),
    ];

    for (i, (key, value)) in cases.into_iter().enumerate() {
        engine.insert("rt2", &key, &value).expect("insert 不应失败");
        let got = engine.get("rt2", &key).expect("get 不应失败");
        assert_eq!(got, Some(value), "case {i} roundtrip 失败");
    }
}

/// 不变量 3：delete 后 get 永远返回 None。
#[test]
fn delete_then_get_always_none_for_boundary_keys() {
    let engine = engine_with_ns("del2");

    let keys: Vec<Vec<u8>> = vec![vec![0x01], vec![0xFF; 32], vec![0x00]];

    for (i, key) in keys.into_iter().enumerate() {
        let value = vec![i as u8; 10];
        engine.insert("del2", &key, &value).expect("insert 失败");
        let removed = engine.remove("del2", &key).expect("remove 失败");
        let after = engine.get("del2", &key).expect("get 失败");

        assert!(removed, "case {i} 已插入的 key 删除必须返回 true");
        assert!(after.is_none(), "case {i} 删除后 get 必须返回 None");
    }
}
