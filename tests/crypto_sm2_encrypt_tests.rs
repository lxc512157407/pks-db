//! crypto/sm2/encrypt.rs 行为深度加固测试
//!
//! 对标源文件：src/crypto/sm2/encrypt.rs（GB/T 32918.4-2016 SM2 公钥加密/解密/ECDH）。
//! 定位：sm2_kat_tests.rs 已覆盖 happy-path roundtrip；本文件补齐**错误路径 + 鲁棒性 +
//! ECDH 代数律 + proptest 不变量**（铁律 17 / 铁律 29 阶段 2 加固）。
//!
//! 加固要点（test-quality-hardening 7 步）：
//! - 步骤 B：覆盖 sm2_decrypt 三条 Err 分支（长度不足 / 首字节非 0x04 / C3 篡改）
//! - 步骤 C：proptest ≥3（encrypt↔decrypt roundtrip / ECDH 交换律 / 密文格式不变量）
//! - 步骤 D：相似错误路径用表驱动参数化（铁律 22）
//! - 步骤 G：每条 Err 分支断言错误类型 + 关键消息

use pks_db::crypto::sm2::{Sm2KeyPair, sm2_decrypt, sm2_ecdh, sm2_encrypt};
use proptest::prelude::*;

// ===========================================================================
// sm2_decrypt 错误路径（步骤 B + G，表驱动参数化，铁律 22）
// ===========================================================================

/// 密文长度 < 97（C1 65 + C3 32 + C2 ≥ 0）的若干边界都应被拒绝，且错误消息含最小长度提示。
#[test]
fn decrypt_rejects_too_short_ciphertext_at_length_boundaries() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");

    // Arrange — 覆盖 0 / 1 / 64 / 96 字节四个边界（均 < 最小 97）
    let cases: &[(usize, &str)] = &[
        (0, "空输入"),
        (1, "1 字节"),
        (64, "64 字节"),
        (96, "恰好 97-1 字节"),
    ];

    for &(len, desc) in cases {
        let too_short = vec![0x04u8; len];

        // Act
        let result = sm2_decrypt(&keypair, &too_short);

        // Assert — Err 且消息含最小长度线索
        assert!(result.is_err(), "[{desc}] 长度 {len} < 97 应返回错误");
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("97") || err.contains("长度不足"),
            "[{desc}] 错误消息应提示最小 97 字节，实际：{err}"
        );
    }
}

/// 密文首字节非 0x04 的若干取值都应被拒绝，且错误消息提示首字节格式。
#[test]
fn decrypt_rejects_invalid_prefix_bytes() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");

    // Arrange — 覆盖 0x00 / 0x03 / 0x05 三个非法前缀（0x04 为唯一合法值）
    for &prefix in &[0x00u8, 0x03, 0x05] {
        let mut bad = vec![0x04u8; 97];
        bad[0] = prefix;

        // Act
        let result = sm2_decrypt(&keypair, &bad);

        // Assert
        assert!(result.is_err(), "首字节 0x{prefix:02X} 非 0x04 应返回错误");
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("0x04") || err.contains("首字节"),
            "前缀 0x{prefix:02X} 错误消息应提示首字节，实际：{err}"
        );
    }
}

/// 篡改 C3 任一端点字节（首/末）都应导致常量时间哈希验证失败。
#[test]
fn decrypt_rejects_tampered_c3_mac() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    let message = b"C3 tamper detection";

    // Arrange — 加密后翻转 C3 首字节（offset 65）
    let mut ciphertext = sm2_encrypt(&keypair.public_key, message).expect("加密应成功");
    ciphertext[65] ^= 0xFF;

    // Act
    let result = sm2_decrypt(&keypair, &ciphertext);

    // Assert — C3 是 MAC 类校验，篡改后必须拒绝
    assert!(result.is_err(), "C3 首字节篡改后解密应失败");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("C3") || err.contains("验证"),
        "错误消息应提示 C3 验证失败，实际：{err}"
    );
}

/// 翻转 C3 末字节（offset 96）同样应被常量时间比较捕获。
#[test]
fn decrypt_rejects_tampered_c3_last_byte() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    let message = b"C3 last byte tamper";

    let mut ciphertext = sm2_encrypt(&keypair.public_key, message).expect("加密应成功");
    ciphertext[96] ^= 0xFF;

    assert!(
        sm2_decrypt(&keypair, &ciphertext).is_err(),
        "C3 末字节篡改应失败"
    );
}

/// 用错误密钥对解密：dB·C1 ≠ dA·C1，C3 必然不匹配。
#[test]
fn decrypt_fails_with_wrong_keypair() {
    let alice = Sm2KeyPair::generate().expect("Alice 密钥生成应成功");
    let bob = Sm2KeyPair::generate().expect("Bob 密钥生成应成功");
    let message = b"only Alice can read this";

    let ciphertext = sm2_encrypt(&alice.public_key, message).expect("加密应成功");

    assert!(
        sm2_decrypt(&bob, &ciphertext).is_err(),
        "用 Bob 的私钥解密 Alice 的密文应失败（C3 不匹配）"
    );
}

// ===========================================================================
// sm2_encrypt 鲁棒性 + 密文格式（步骤 B 边界 + E 断言深度）
// ===========================================================================

/// 密文长度 = 65(C1) + 32(C3) + len(plaintext)，首字节固定 0x04。
#[test]
fn encrypt_emits_correct_ciphertext_layout() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");

    // Arrange — 覆盖空 / 1 字节 / KDF 单轮边界(32) / 双轮边界(64) / 长消息
    let plaintexts: &[&[u8]] = &[b"", b"X", &[0xAB; 32], &[0xAB; 64], &[0x42; 1024]];

    for &pt in plaintexts {
        // Act
        let ciphertext = sm2_encrypt(&keypair.public_key, pt).expect("加密应成功");

        // Assert — 布局严格：前缀 0x04 + 65(C1) + 32(C3) + 明文等长 C2
        assert_eq!(ciphertext[0], 0x04, "首字节应为未压缩点前缀 0x04");
        assert_eq!(
            ciphertext.len(),
            1 + 64 + 32 + pt.len(),
            "密文长度应为 97 + 明文长度"
        );
    }
}

/// 64 字节消息（= 2×SM3 输出，KDF 双轮边界）加解密往返。
#[test]
fn encrypt_decrypt_roundtrips_at_kdf_two_round_boundary() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    let message = b"0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF";

    let ciphertext = sm2_encrypt(&keypair.public_key, message).expect("加密应成功");
    let decrypted = sm2_decrypt(&keypair, &ciphertext).expect("解密应成功");

    assert_eq!(decrypted.as_slice(), *message, "64 字节消息往返应还原");
}

/// 连续加密不挂起（验证重试退避不会在 CSPRNG 正常时死循环）。
#[test]
fn encrypt_does_not_hang_across_repeated_calls() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");

    for i in 0..20 {
        let msg = format!("repeated-encrypt-{i}");
        let ct = sm2_encrypt(&keypair.public_key, msg.as_bytes()).expect("加密应成功");
        assert!(ct.len() >= 97, "密文长度至少 97 字节");
    }
}

// ===========================================================================
// sm2_ecdh 密钥交换（代数律，步骤 C2）
// ===========================================================================

/// ECDH 交换律：sm2_ecdh(a, B) == sm2_ecdh(b, A)。
#[test]
fn ecdh_both_parties_derive_identical_shared_secret() {
    let alice = Sm2KeyPair::generate().expect("Alice 密钥生成应成功");
    let bob = Sm2KeyPair::generate().expect("Bob 密钥生成应成功");

    let alice_shared = sm2_ecdh(&alice, &bob.public_key).expect("曲线上的对端公钥，ECDH 应成功");
    let bob_shared = sm2_ecdh(&bob, &alice.public_key).expect("曲线上的对端公钥，ECDH 应成功");

    assert_eq!(alice_shared, bob_shared, "ECDH 双方应派生相同共享密钥");
}

/// ECDH 输出为 32 字节 SM3 摘要且非全零。
#[test]
fn ecdh_output_is_32_byte_nonzero_digest() {
    let alice = Sm2KeyPair::generate().expect("密钥生成应成功");
    let bob = Sm2KeyPair::generate().expect("密钥生成应成功");

    let shared = sm2_ecdh(&alice, &bob.public_key).expect("曲线上的对端公钥，ECDH 应成功");

    assert_eq!(shared.len(), 32, "ECDH 输出应为 32 字节");
    assert_ne!(shared, [0u8; 32], "ECDH 输出不应全零");
}

/// ECDH 确定性：相同输入产生相同输出（哈希纯函数性质）。
#[test]
fn ecdh_is_deterministic_for_same_inputs() {
    let alice = Sm2KeyPair::generate().expect("密钥生成应成功");
    let bob = Sm2KeyPair::generate().expect("密钥生成应成功");

    let s1 = sm2_ecdh(&alice, &bob.public_key).expect("曲线上的对端公钥，ECDH 应成功");
    let s2 = sm2_ecdh(&alice, &bob.public_key).expect("曲线上的对端公钥，ECDH 应成功");

    assert_eq!(s1, s2, "ECDH 相同输入应产生相同输出");
}

/// 不同对端公钥派生不同共享密钥（区分性）。
#[test]
fn ecdh_different_peers_yield_different_secrets() {
    let alice = Sm2KeyPair::generate().expect("Alice 密钥生成应成功");
    let bob = Sm2KeyPair::generate().expect("Bob 密钥生成应成功");
    let carol = Sm2KeyPair::generate().expect("Carol 密钥生成应成功");

    let with_bob = sm2_ecdh(&alice, &bob.public_key).expect("曲线上的对端公钥，ECDH 应成功");
    let with_carol = sm2_ecdh(&alice, &carol.public_key).expect("曲线上的对端公钥，ECDH 应成功");

    assert_ne!(with_bob, with_carol, "不同对端应派生不同共享密钥");
}

// ===========================================================================
// 确定性 KAT（步骤 F）：固定私钥 → 可复现的往返 + 布局断言
// ===========================================================================

/// 用固定私钥构造密钥对，验证加解密往返与密文布局可复现（KAT 风格）。
/// 注：SM2 加密含随机 nonce k，故 C2/C3 非确定性，但 roundtrip 与布局恒成立。
#[test]
fn encrypt_decrypt_roundtrips_with_fixed_private_key_kat() {
    // Arrange — 固定 32 字节私钥 d=0x77（∈ [1, n-1]，非零且显然 < 曲线阶 n）
    let mut d_bytes = [0u8; 32];
    d_bytes[31] = 0x77;
    let keypair = Sm2KeyPair::from_private_key(&d_bytes).expect("固定私钥应可构造密钥对");
    let message = b"GB/T 32918.4 deterministic roundtrip";

    // Act
    let ciphertext = sm2_encrypt(&keypair.public_key, message).expect("加密应成功");
    let decrypted = sm2_decrypt(&keypair, &ciphertext).expect("解密应成功");

    // Assert — 固定密钥下 roundtrip 与布局恒成立
    assert_eq!(decrypted.as_slice(), message, "固定密钥往返应还原明文");
    assert_eq!(ciphertext[0], 0x04, "固定密钥密文首字节应为 0x04");
    assert_eq!(
        ciphertext.len(),
        97 + message.len(),
        "密文布局应匹配明文长度"
    );
}

// ===========================================================================
// proptest 不变量（步骤 C，≥3）
// ===========================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// C1 roundtrip：任意明文，decrypt(encrypt(pt)) == pt（随机 nonce 不破坏可逆性）。
    #[test]
    fn encrypt_decrypt_roundtrip_holds_for_arbitrary_plaintext(
        pt in prop::collection::vec(any::<u8>(), 0..200)
    ) {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");

        let ciphertext = sm2_encrypt(&keypair.public_key, &pt).expect("加密应成功");
        let recovered = sm2_decrypt(&keypair, &ciphertext).expect("解密应成功");

        prop_assert_eq!(recovered, pt, "任意明文加解密往返必须还原");
    }

    /// C2 代数律（交换律）：sm2_ecdh(a,B) == sm2_ecdh(b,A) 对任意两密钥对成立。
    #[test]
    fn ecdh_symmetry_holds_between_two_parties(
        _ in 0u8..1 // 仅用于触发多次运行；密钥由 generate 随机
    ) {
        let alice = Sm2KeyPair::generate().expect("Alice 密钥生成应成功");
        let bob = Sm2KeyPair::generate().expect("Bob 密钥生成应成功");

        let s_ab = sm2_ecdh(&alice, &bob.public_key).expect("曲线上的对端公钥，ECDH 应成功");
        let s_ba = sm2_ecdh(&bob, &alice.public_key).expect("曲线上的对端公钥，ECDH 应成功");

        prop_assert_eq!(s_ab, s_ba, "ECDH 交换律必须成立");
    }

    /// C3 密文格式不变量：任意明文加密结果恒满足 前缀0x04 且 len == 97 + len(pt)。
    #[test]
    fn ciphertext_layout_invariant_holds(
        pt in prop::collection::vec(any::<u8>(), 0..200)
    ) {
        let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");

        let ct = sm2_encrypt(&keypair.public_key, &pt).expect("加密应成功");

        prop_assert_eq!(ct[0], 0x04, "首字节恒为 0x04");
        prop_assert_eq!(ct.len(), 97 + pt.len(), "密文长度恒为 97 + 明文长度");
    }
}
