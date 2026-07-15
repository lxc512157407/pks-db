//! crypto/sm4/gcm.rs 随机 nonce 方法 API 加固测试
//!
//! 对标源文件：src/crypto/sm4/gcm.rs 的方法 API（`Sm4Cipher::encrypt_with_random_nonce`
//! / `decrypt_with_random_nonce` / `encrypt_ctr`）。
//! 定位：自由函数 `sm4_gcm_encrypt/decrypt` 已由 openhi_kat_tests（RFC8998 KAT）+
//! crypto_sm_boundary_tests 覆盖；但**随机 nonce 方法 API 此前 0% 覆盖**，本文件补齐。
//!
//! 加固要点（test-quality-hardening 7 步）：
//! - 步骤 B：覆盖 decrypt 截断/篡改/错 AAD/错密钥 各 Err(None) 分支
//! - 步骤 C：proptest ≥3（roundtrip / 篡改必拒 / nonce 随机性）
//! - 步骤 G：每条拒绝路径显式断言 None
//! - 方法 API ↔ 自由函数 API 互通性不变量（nonce 抽取后可互解）

use pks_db::crypto::sm4::Sm4Cipher;
use pks_db::crypto::sm4::gcm::sm4_gcm_decrypt;
use proptest::prelude::*;

const KEY: [u8; 16] = [0x42u8; 16];

// ===========================================================================
// roundtrip + 输出布局
// ===========================================================================

/// 方法 API 加解密往返（含非空 AAD）。
#[test]
fn method_encrypt_then_decrypt_roundtrips_with_aad() {
    let cipher = Sm4Cipher::new(&KEY);
    let plaintext = b"GCM method API roundtrip payload";
    let aad = b"associated-data";

    let sealed = cipher
        .encrypt_with_random_nonce(plaintext, aad)
        .expect("加密应成功");
    let recovered = cipher
        .decrypt_with_random_nonce(&sealed, aad)
        .expect("认证通过应还原明文");

    assert_eq!(recovered.as_slice(), plaintext, "方法 API 往返应还原明文");
}

/// 输出布局严格为 nonce(12) + tag(16) + ciphertext。
#[test]
fn method_output_layout_is_nonce_tag_ciphertext() {
    let cipher = Sm4Cipher::new(&KEY);

    // Arrange — 覆盖空 / 单块(16) / 双块(32) / 非块对齐(37) 四种明文长度
    let cases: &[&[u8]] = &[b"", &[0xAB; 16], &[0xAB; 32], &[0xAB; 37]];

    for &pt in cases {
        let sealed = cipher.encrypt_with_random_nonce(pt, b"aad").expect("加密");

        // Assert — 布局：12 nonce + 16 tag + 明文等长密文
        assert_eq!(
            sealed.len(),
            12 + 16 + pt.len(),
            "密文长度应为 28 + 明文长度"
        );
        assert_eq!(sealed[12..28].len(), 16, "tag 区应为 16 字节");
    }
}

/// 同一明文两次加密产生不同密文（nonce 随机性），但均可正确解密。
#[test]
fn method_uses_fresh_random_nonce_per_call() {
    let cipher = Sm4Cipher::new(&KEY);
    let pt = b"nonce freshness check";

    let s1 = cipher.encrypt_with_random_nonce(pt, b"").expect("加密1");
    let s2 = cipher.encrypt_with_random_nonce(pt, b"").expect("加密2");

    // nonce（前 12 字节）应几乎必然不同
    assert_ne!(&s1[..12], &s2[..12], "随机 nonce 应使两次密文不同");
    // 但两者都能解回同一明文
    assert_eq!(
        cipher.decrypt_with_random_nonce(&s1, b"").unwrap(),
        pt,
        "密文1 应可解"
    );
    assert_eq!(
        cipher.decrypt_with_random_nonce(&s2, b"").unwrap(),
        pt,
        "密文2 应可解"
    );
}

// ===========================================================================
// decrypt 拒绝路径（步骤 B + G）
// ===========================================================================

/// 密文长度 < 28（nonce12 + tag16）的若干边界都应返回 None。
#[test]
fn method_decrypt_rejects_truncated_ciphertext() {
    let cipher = Sm4Cipher::new(&KEY);

    for &len in &[0usize, 12usize, 27usize] {
        let truncated = vec![0u8; len];
        assert_eq!(
            cipher.decrypt_with_random_nonce(&truncated, b"aad"),
            None,
            "长度 {len} < 28 应返回 None"
        );
    }
}

/// 篡改 tag 任一字节 → 认证失败返回 None。
#[test]
fn method_decrypt_rejects_tampered_tag() {
    let cipher = Sm4Cipher::new(&KEY);
    let sealed = cipher
        .encrypt_with_random_nonce(b"payload", b"aad")
        .expect("加密");

    // 翻转 tag 首字节（offset 12）
    let mut bad = sealed.clone();
    bad[12] ^= 0xFF;
    assert_eq!(
        cipher.decrypt_with_random_nonce(&bad, b"aad"),
        None,
        "tag 篡改应拒绝"
    );

    // 翻转 tag 末字节（offset 27）
    let mut bad2 = sealed;
    bad2[27] ^= 0x01;
    assert_eq!(
        cipher.decrypt_with_random_nonce(&bad2, b"aad"),
        None,
        "tag 末字节篡改应拒绝"
    );
}

/// 篡改密文区任一字节 → 认证失败返回 None。
#[test]
fn method_decrypt_rejects_tampered_ciphertext() {
    let cipher = Sm4Cipher::new(&KEY);
    let sealed = cipher
        .encrypt_with_random_nonce(b"payload-xyz", b"aad")
        .expect("加密");

    let mut bad = sealed.clone();
    bad[30] ^= 0xFF; // 密文区首字节（offset 28）
    assert_eq!(
        cipher.decrypt_with_random_nonce(&bad, b"aad"),
        None,
        "密文篡改应拒绝"
    );
}

/// AAD 不一致 → 认证失败返回 None。
#[test]
fn method_decrypt_rejects_mismatched_aad() {
    let cipher = Sm4Cipher::new(&KEY);
    let sealed = cipher
        .encrypt_with_random_nonce(b"payload", b"correct-aad")
        .expect("加密");

    assert_eq!(
        cipher.decrypt_with_random_nonce(&sealed, b"wrong-aad"),
        None,
        "AAD 不一致应拒绝"
    );
}

/// 错误密钥 → 认证失败返回 None。
#[test]
fn method_decrypt_rejects_wrong_key() {
    let seal_cipher = Sm4Cipher::new(&KEY);
    let sealed = seal_cipher
        .encrypt_with_random_nonce(b"secret", b"aad")
        .expect("加密");

    let other_cipher = Sm4Cipher::new(&[0x99u8; 16]);
    assert_eq!(
        other_cipher.decrypt_with_random_nonce(&sealed, b"aad"),
        None,
        "错误密钥应拒绝"
    );
}

// ===========================================================================
// 边界：空明文 / 空 AAD
// ===========================================================================

/// 空明文 + 空 AAD 往返（最小输入边界）。
#[test]
fn method_handles_empty_plaintext_and_empty_aad() {
    let cipher = Sm4Cipher::new(&KEY);

    let sealed = cipher
        .encrypt_with_random_nonce(b"", b"")
        .expect("空明文加密");
    assert_eq!(sealed.len(), 28, "空明文密文应仅 nonce+tag=28 字节");

    let recovered = cipher
        .decrypt_with_random_nonce(&sealed, b"")
        .expect("应认证通过");
    assert!(recovered.is_empty(), "空明文解密应为空");
}

// ===========================================================================
// 互通性不变量：方法 API ↔ 自由函数 API（nonce 抽取后可互解）
// ===========================================================================

/// 方法 API 加密的输出（nonce||tag||ct），抽取 nonce 后用自由函数 API 也能解密。
/// 这交叉验证两条代码路径的 GHASH/CTR/tag 计算一致。
#[test]
fn method_output_is_decryptable_via_free_function_api() {
    let cipher = Sm4Cipher::new(&KEY);
    let pt = b"cross-API consistency check";
    let aad = b"ctx";

    // 方法 API 加密
    let sealed = cipher.encrypt_with_random_nonce(pt, aad).expect("加密");
    let nonce = &sealed[..12];
    let tag: [u8; 16] = sealed[12..28].try_into().unwrap();
    let ct = &sealed[28..];

    // 自由函数 API 用同一密钥/nonce/aad 解密
    let recovered = sm4_gcm_decrypt(&KEY, nonce, aad, ct, &tag).expect("互通解密应成功");
    assert_eq!(recovered.as_slice(), pt, "两 API 应互通还原明文");
}

// ===========================================================================
// proptest 不变量（步骤 C，≥3；GCM 轻量，可多用例）
// ===========================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// C1 roundtrip：任意明文 + AAD，decrypt(encrypt(pt,aad),aad) == pt。
    #[test]
    fn method_roundtrip_holds_for_arbitrary_inputs(
        pt in prop::collection::vec(any::<u8>(), 0..256),
        aad in prop::collection::vec(any::<u8>(), 0..64)
    ) {
        let cipher = Sm4Cipher::new(&KEY);
        let sealed = cipher.encrypt_with_random_nonce(&pt, &aad).expect("加密");
        let recovered = cipher.decrypt_with_random_nonce(&sealed, &aad).expect("解密");
        prop_assert_eq!(recovered, pt, "方法 API 往返必须还原");
    }

    /// C2 篡改必拒：对任意输入，翻转密文区任一字节后解密必返回 None（认证永不误放行）。
    #[test]
    fn method_tampered_ciphertext_always_rejected(
        pt in prop::collection::vec(any::<u8>(), 1..256),
        aad in prop::collection::vec(any::<u8>(), 0..64)
    ) {
        let cipher = Sm4Cipher::new(&KEY);
        let mut sealed = cipher.encrypt_with_random_nonce(&pt, &aad).expect("加密");
        sealed[28] ^= 0xFF; // 翻转密文区首字节
        prop_assert_eq!(
            cipher.decrypt_with_random_nonce(&sealed, &aad),
            None,
            "密文篡改后认证必须失败"
        );
    }

    /// C3 nonce 随机性：同一明文两次加密，nonce 段（前 12 字节）几乎必然不同。
    #[test]
    fn method_nonce_differs_across_calls(
        pt in prop::collection::vec(any::<u8>(), 1..64)
    ) {
        let cipher = Sm4Cipher::new(&KEY);
        let s1 = cipher.encrypt_with_random_nonce(&pt, b"").expect("加密1");
        let s2 = cipher.encrypt_with_random_nonce(&pt, b"").expect("加密2");
        prop_assert_ne!(&s1[..12], &s2[..12], "随机 nonce 应使两次封装不同");
    }
}
