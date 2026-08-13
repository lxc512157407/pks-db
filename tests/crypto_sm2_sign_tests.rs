#![cfg(feature = "test-vectors")]
//! crypto/sm2/sign.rs 覆盖率补充测试
//!
//! 测试覆盖缺口（已有 sm2_kat_tests.rs / hedged_nonce_tests.rs /
//! round8_p2_security_tests.rs 覆盖正常路径）：
//! - sign_deterministic 错误路径：k=0, k>=n
//! - verify 拒绝：r=0, s=0, r>=n, s>=n, t=(r+s) mod n = 0
//! - sign_with_id / verify_with_id 自定义用户标识
//! - to_bytes 显式格式验证
//!
//! 不可达分支（不做测试）：
//! - sign_with_id 两轮 hedged nonce 均失败（CSPRNG 级，概率≈0）
//! - verify point.is_infinity()（数学上不可达）
//! - compute_za/U256::from_bytes_be 在 verify 中返回 Err（SM3 固定 32 字节）
//! - batch_verify_signatures（#[cfg(feature="gpu")] 禁用）
//
// 注：sign_deterministic 受 `#[cfg(any(test, feature = "test-vectors"))]` 门控
// （KAT 测试专用）。集成测试二进制中 crate 的 cfg(test) 不生效，故本文件需
// test-vectors feature 才编译（与 sm2_kat_tests.rs 一致）。
use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm2Curve;
use pks_db::crypto::sm2::{Sm2KeyPair, Sm2Signature};

/// 辅助：生成测试用密钥对
fn gen_keypair() -> Sm2KeyPair {
    Sm2KeyPair::generate().expect("密钥生成应成功")
}

// ---------------------------------------------------------------------------
// sign_deterministic 错误路径（compute_r_s 返回 None）
// ---------------------------------------------------------------------------

/// k=0 时 sign_deterministic 应返回错误
#[test]
fn sign_deterministic_rejects_k_zero() {
    let keypair = gen_keypair();
    let message = b"k zero test";
    let k_zero = U256::ZERO;

    let result = Sm2Signature::sign_deterministic(&keypair, message, &k_zero, b"test-id");

    assert!(
        result.is_err(),
        "k=0 时 compute_r_s 返回 None，sign_deterministic 应返回错误"
    );
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("k 不合法") || err.contains("k=0"),
        "错误消息应提示 k 不合法，实际: {}",
        err
    );
}

/// k >= n 时 sign_deterministic 应返回错误（用曲线阶 n 本身做 k）
#[test]
fn sign_deterministic_rejects_k_ge_n() {
    let keypair = gen_keypair();
    let message = b"k >= n test";
    let curve = Sm2Curve::params();
    let k_ge_n = U256::from_bytes_be(&curve.n.to_bytes_be()).expect("n 序列化应成功");

    let result = Sm2Signature::sign_deterministic(&keypair, message, &k_ge_n, b"test-id");

    assert!(
        result.is_err(),
        "k >= n 时 compute_r_s 返回 None，sign_deterministic 应返回错误"
    );
}

/// sign_deterministic 使用合法 k 应成功并可通过验签
#[test]
fn sign_deterministic_with_valid_k_verifies() {
    let keypair = gen_keypair();
    let message = b"valid deterministic k";
    // 使用 curve.n - 1 作为合法 k（< n 且非零）
    let curve = Sm2Curve::params();
    let k_valid = curve.n.sub_mod(&U256::ONE, &curve.n);

    let sig = Sm2Signature::sign_deterministic(&keypair, message, &k_valid, b"test-id")
        .expect("合法 k 应签名成功");

    assert!(
        Sm2Signature::verify_with_id(&keypair.public_key, message, &sig, b"test-id"),
        "确定性签名应通过相同 ID 验签"
    );
}

// ---------------------------------------------------------------------------
// verify 拒绝：r/s 为零或超出范围
// ---------------------------------------------------------------------------

/// r=0 的签名应被拒绝
#[test]
fn verify_rejects_r_zero() {
    let keypair = gen_keypair();
    let sig = Sm2Signature {
        r: U256::ZERO,
        s: U256::ONE,
    };

    let valid = Sm2Signature::verify(&keypair.public_key, b"any message", &sig);
    assert!(!valid, "r=0 的签名应被验签拒绝");
}

/// s=0 的签名应被拒绝
#[test]
fn verify_rejects_s_zero() {
    let keypair = gen_keypair();
    let sig = Sm2Signature {
        r: U256::ONE,
        s: U256::ZERO,
    };

    let valid = Sm2Signature::verify(&keypair.public_key, b"any message", &sig);
    assert!(!valid, "s=0 的签名应被验签拒绝");
}

/// r >= n 的签名应被拒绝（r = U256::MAX）
#[test]
fn verify_rejects_r_ge_n() {
    let keypair = gen_keypair();
    let max_u256 = U256::from_bytes_be(&[0xFFu8; 32]).expect("U256::MAX 构造应成功");
    let sig = Sm2Signature {
        r: max_u256,
        s: U256::ONE,
    };

    let valid = Sm2Signature::verify(&keypair.public_key, b"any message", &sig);
    assert!(!valid, "r >= n 的签名应被验签拒绝");
}

/// s >= n 的签名应被拒绝（s = U256::MAX）
#[test]
fn verify_rejects_s_ge_n() {
    let keypair = gen_keypair();
    let max_u256 = U256::from_bytes_be(&[0xFFu8; 32]).expect("U256::MAX 构造应成功");
    let sig = Sm2Signature {
        r: U256::ONE,
        s: max_u256,
    };

    let valid = Sm2Signature::verify(&keypair.public_key, b"any message", &sig);
    assert!(!valid, "s >= n 的签名应被验签拒绝");
}

/// t = (r+s) mod n = 0 的签名应被拒绝
#[test]
fn verify_rejects_t_zero_mod_n() {
    let keypair = gen_keypair();
    let curve = Sm2Curve::params();
    // 构造 s = n - r，使得 (r + s) mod n = 0
    let r = U256::ONE;
    let s = curve.n.sub_mod(&r, &curve.n); // s = n - 1

    let sig = Sm2Signature { r, s };

    let valid = Sm2Signature::verify(&keypair.public_key, b"any message", &sig);
    assert!(!valid, "t = (r+s) mod n = 0 的签名应被验签拒绝");
}

// ---------------------------------------------------------------------------
// sign_with_id / verify_with_id 自定义用户标识
// ---------------------------------------------------------------------------

/// 使用自定义 ID 签名并通过相同 ID 验签
#[test]
fn sign_with_id_and_verify_with_id_custom_id_roundtrip() {
    let keypair = gen_keypair();
    let message = b"custom ID roundtrip";
    let custom_id = b"alice@example.com";

    let sig =
        Sm2Signature::sign_with_id(&keypair, message, custom_id).expect("自定义 ID 签名应成功");

    let valid = Sm2Signature::verify_with_id(&keypair.public_key, message, &sig, custom_id);
    assert!(valid, "自定义 ID 签名应通过相同 ID 验签");
}

/// 使用 ID_A 签名但用 ID_B 验签应失败（ID 不匹配导致 ZA ≠ ZA'）
#[test]
fn sign_with_id_alice_verify_with_bob_id_fails() {
    let keypair = gen_keypair();
    let message = b"ID mismatch test";
    let id_alice = b"alice@example.com";
    let id_bob = b"bob@example.com";

    let sig = Sm2Signature::sign_with_id(&keypair, message, id_alice).expect("签名应成功");

    let valid = Sm2Signature::verify_with_id(&keypair.public_key, message, &sig, id_bob);
    assert!(
        !valid,
        "用 Alice 的 ID 签名后用 Bob 的 ID 验签应失败（ZA 不一致）"
    );
}

/// 不同用户标识产生不同的签名 r（因为 ZA 不同 → e 不同 → r 不同）
#[test]
fn sign_with_id_different_ids_produce_different_r() {
    let keypair = gen_keypair();
    let message = b"same message";
    let id_a = b"user-a";
    let id_b = b"user-b";

    let sig_a = Sm2Signature::sign_with_id(&keypair, message, id_a).expect("ID-a 签名应成功");
    let sig_b = Sm2Signature::sign_with_id(&keypair, message, id_b).expect("ID-b 签名应成功");

    // 不同 ID → 不同 e → 不同 (r, s)（虽然 hedged nonce 本身也产生不同 k，
    // 但即使 nonce 相同，r 也应不同；这里仅验证两次签名不完全一致）
    assert_ne!(sig_a.to_bytes(), sig_b.to_bytes(), "不同 ID 应产生不同签名");
}

// ---------------------------------------------------------------------------
// to_bytes / from_bytes 显式验证
// ---------------------------------------------------------------------------

/// to_bytes 输出为 64 字节 r || s 格式
#[test]
fn to_bytes_is_64_bytes_r_concat_s() {
    let keypair = gen_keypair();
    let sig = Sm2Signature::sign(&keypair, b"format test").expect("签名应成功");

    let bytes = sig.to_bytes();
    assert_eq!(bytes.len(), 64, "to_bytes 应为 64 字节");
    assert_eq!(&bytes[..32], &sig.r.to_bytes_be(), "前 32 字节应为 r");
    assert_eq!(&bytes[32..], &sig.s.to_bytes_be(), "后 32 字节应为 s");
}

/// from_bytes 往返：合法签名序列化后反序列化一致
#[test]
fn from_bytes_roundtrip() {
    let keypair = gen_keypair();
    let original = Sm2Signature::sign(&keypair, b"bytes roundtrip").expect("签名应成功");

    let bytes = original.to_bytes();
    let restored = Sm2Signature::from_bytes(&bytes).expect("反序列化应成功");

    assert_eq!(original.to_bytes(), restored.to_bytes(), "序列化往返应一致");
}
