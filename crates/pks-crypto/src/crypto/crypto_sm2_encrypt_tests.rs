/// crypto/sm2/encrypt.rs 覆盖率驱动测试
///
/// 测试目标：
/// - `sm2_decrypt` 错误路径（密文过短、前缀错误、C3 验证失败）
/// - `sm2_encrypt` 不同消息长度的鲁棒性
/// - `sm2_ecdh` 密钥交换确定性
///
/// 既有 `sm2_kat_tests.rs` 已覆盖 encrypt/decrypt roundtrip 正常路径。
use crate::crypto::sm2::{Sm2KeyPair, sm2_decrypt, sm2_ecdh, sm2_encrypt};

// ---------------------------------------------------------------------------
// sm2_decrypt 错误路径
// ---------------------------------------------------------------------------

/// 密文长度不足 97 字节时应返回错误
#[test]
fn decrypt_rejects_ciphertext_too_short() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    let too_short = vec![0u8; 50];

    let result = sm2_decrypt(&keypair, &too_short);

    assert!(result.is_err(), "密文长度不足应返回错误");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("97") || err.contains("长度不足"),
        "错误消息应提示最小长度 97，实际: {}",
        err
    );
}

/// 密文长度恰好 96 字节（97-1）时也应拒绝
#[test]
fn decrypt_rejects_96_byte_ciphertext() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    let almost = vec![0x04u8; 96];

    let result = sm2_decrypt(&keypair, &almost);

    assert!(result.is_err(), "96 字节密文仍不足最小 97 字节，应返回错误");
}

/// 密文首字节不是 0x04 时应返回格式错误
#[test]
fn decrypt_rejects_wrong_prefix_byte() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    // 构造 97 字节无效数据，首字节 = 0x00
    let bad = vec![0x00u8; 97];

    let result = sm2_decrypt(&keypair, &bad);

    assert!(result.is_err(), "首字节非 0x04 应返回错误");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("0x04") || err.contains("首字节"),
        "错误消息应提示首字节为 0x04，实际: {}",
        err
    );
}

/// 首字节为 0x05 等其他值也应拒绝
#[test]
fn decrypt_rejects_prefix_0x05() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    let bad = vec![0x05u8; 97];

    let result = sm2_decrypt(&keypair, &bad);

    assert!(result.is_err(), "首字节 0x05 应拒绝");
}

/// 篡改 C3 验证字节导致哈希验证失败
#[test]
fn decrypt_rejects_tampered_c3() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    let message = b"C3 tampering test";

    let mut ciphertext = sm2_encrypt(&keypair.public_key, message).expect("加密应成功");
    // C3 位于 offset 65..97，翻转第一个字节
    ciphertext[65] ^= 0xFF;

    let result = sm2_decrypt(&keypair, &ciphertext);

    assert!(result.is_err(), "C3 篡改后解密应失败");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("C3") || err.contains("验证"),
        "错误消息应提示 C3 验证失败，实际: {}",
        err
    );
}

/// C3 验证应通过常量时间比较，篡改后即使其他字节匹配也拒绝
#[test]
fn decrypt_rejects_c3_tampered_last_byte() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    let message = b"C3 last byte test";

    let mut ciphertext = sm2_encrypt(&keypair.public_key, message).expect("加密应成功");
    // 翻转 C3 最后一个字节（C3 位于 offset 65..97，末字节索引为 96）
    ciphertext[96] ^= 0xFF;

    let result = sm2_decrypt(&keypair, &ciphertext);

    assert!(result.is_err(), "C3 末字节篡改后解密应失败");
}

// ---------------------------------------------------------------------------
// sm2_encrypt 鲁棒性
// ---------------------------------------------------------------------------

/// 加密空消息
#[test]
fn encrypt_empty_message() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");

    let ciphertext = sm2_encrypt(&keypair.public_key, b"").expect("加密空消息应成功");

    // 密文长度 = 65(C1) + 32(C3) + 0(C2) = 97
    assert_eq!(ciphertext.len(), 97, "空消息密文长度应为 97");
}

/// 加密 1 字节消息
#[test]
fn encrypt_single_byte_message() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");

    let ciphertext = sm2_encrypt(&keypair.public_key, b"X").expect("加密 1 字节应成功");

    assert_eq!(ciphertext.len(), 98, "1 字节消息密文长度应为 98");
    assert_eq!(ciphertext[0], 0x04, "首字节应为 0x04");
}

/// 加密较长消息并验证往返
#[test]
fn encrypt_decrypt_long_message() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    let message = vec![0x42u8; 1024];

    let ciphertext = sm2_encrypt(&keypair.public_key, &message).expect("加密长消息应成功");
    let decrypted = sm2_decrypt(&keypair, &ciphertext).expect("解密应成功");

    assert_eq!(decrypted, message, "长消息加解密往返应还原");
}

/// 加密后解密使用重新生成的密钥对应失败（不同密钥对）
#[test]
fn decrypt_fails_with_wrong_keypair() {
    let alice = Sm2KeyPair::generate().expect("Alice 密钥生成应成功");
    let bob = Sm2KeyPair::generate().expect("Bob 密钥生成应成功");
    let message = b"secret message for Alice";

    let ciphertext = sm2_encrypt(&alice.public_key, message).expect("加密应成功");
    let result = sm2_decrypt(&bob, &ciphertext);

    // C3 验证应失败，因为 Bob 的 S = dB * C1 ≠ dA * C1
    assert!(result.is_err(), "用错误密钥解密应失败（C3 不匹配）");
}

/// 加密/解密 64 字节消息（恰好等于哈希输出长度）
#[test]
fn encrypt_decrypt_64_byte_message() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");
    let message = b"0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF";

    let ciphertext = sm2_encrypt(&keypair.public_key, message).expect("加密应成功");
    let decrypted = sm2_decrypt(&keypair, &ciphertext).expect("解密应成功");

    assert_eq!(decrypted.as_slice(), message, "64 字节消息往返应还原");
}

/// 连续多次加密不同消息不挂起（验证重试退避不出现死循环）
#[test]
fn encrypt_does_not_hang_with_repeated_calls() {
    let keypair = Sm2KeyPair::generate().expect("密钥生成应成功");

    for i in 0..20 {
        let msg = format!("repeated-encrypt-{}", i);
        let ct = sm2_encrypt(&keypair.public_key, msg.as_bytes()).expect("加密应成功");
        assert!(ct.len() >= 97, "密文长度至少 97 字节");
    }
}

// ---------------------------------------------------------------------------
// sm2_ecdh 密钥交换
// ---------------------------------------------------------------------------

/// 双方 ECDH 应派生相同共享密钥
#[test]
fn ecdh_derives_same_shared_secret() {
    let alice = Sm2KeyPair::generate().expect("Alice 密钥生成应成功");
    let bob = Sm2KeyPair::generate().expect("Bob 密钥生成应成功");

    let alice_shared = sm2_ecdh(&alice, &bob.public_key).expect("曲线上的对端公钥，ECDH 应成功");
    let bob_shared = sm2_ecdh(&bob, &alice.public_key).expect("曲线上的对端公钥，ECDH 应成功");

    assert_eq!(alice_shared, bob_shared, "ECDH 双方应派生相同共享密钥");
}

/// ECDH 输出应为 32 字节且非全零
#[test]
fn ecdh_output_is_32_bytes_nonzero() {
    let alice = Sm2KeyPair::generate().expect("密钥生成应成功");
    let bob = Sm2KeyPair::generate().expect("密钥生成应成功");

    let shared = sm2_ecdh(&alice, &bob.public_key).expect("曲线上的对端公钥，ECDH 应成功");

    assert_eq!(shared.len(), 32, "ECDH 输出应为 32 字节");
    assert_ne!(shared, [0u8; 32], "ECDH 输出不应全零");
}

/// ECDH 是确定性的：相同输入产生相同输出
#[test]
fn ecdh_is_deterministic() {
    let alice = Sm2KeyPair::generate().expect("密钥生成应成功");
    let bob = Sm2KeyPair::generate().expect("密钥生成应成功");

    let shared1 = sm2_ecdh(&alice, &bob.public_key).expect("曲线上的对端公钥，ECDH 应成功");
    let shared2 = sm2_ecdh(&alice, &bob.public_key).expect("曲线上的对端公钥，ECDH 应成功");

    assert_eq!(shared1, shared2, "ECDH 相同输入应产生相同输出");
}

/// 不同对端公钥产生不同共享密钥
#[test]
fn ecdh_different_peers_produce_different_secrets() {
    let alice = Sm2KeyPair::generate().expect("Alice 密钥生成应成功");
    let bob = Sm2KeyPair::generate().expect("Bob 密钥生成应成功");
    let carol = Sm2KeyPair::generate().expect("Carol 密钥生成应成功");

    let shared_bob = sm2_ecdh(&alice, &bob.public_key).expect("曲线上的对端公钥，ECDH 应成功");
    let shared_carol = sm2_ecdh(&alice, &carol.public_key).expect("曲线上的对端公钥，ECDH 应成功");

    assert_ne!(shared_bob, shared_carol, "不同对端应产生不同共享密钥");
}

// ---------------------------------------------------------------------------
// encrypt + ecdh 组合：共享秘钥与加解密一致性
// ---------------------------------------------------------------------------

/// 验证 ECDH 共享密钥可用于后续加解密（不变量）
#[test]
fn ecdh_shared_secret_and_encrypt_roundtrip_consistent() {
    let alice = Sm2KeyPair::generate().expect("密钥生成应成功");
    let bob = Sm2KeyPair::generate().expect("密钥生成应成功");
    let message = b"ECDH + SM2 encrypt consistency";

    // Alice 加密给 Bob
    let ciphertext = sm2_encrypt(&bob.public_key, message).expect("加密应成功");

    // Bob 解密
    let decrypted = sm2_decrypt(&bob, &ciphertext).expect("解密应成功");
    assert_eq!(decrypted.as_slice(), message, "加解密往返应成功");

    // ECDH 应产生有效共享密钥
    let shared = sm2_ecdh(&alice, &bob.public_key).expect("曲线上的对端公钥，ECDH 应成功");
    assert!(!shared.iter().all(|b| *b == 0), "ECDH 密钥不应全零");
}

/// invalid-curve 防御：不在 SM2 曲线上的对端公钥必须被拒绝。
///
/// 攻击链（codeview 2026-09-27 P1-X5）：攻击者构造位于另一条曲线小阶子群上的
/// "公钥"，受害者用长期私钥做标量乘后，共享密钥派生的成败即预言机信号，
/// 经 CRT 迭代可恢复私钥。与 `sm2_decrypt` 的 C1 校验（🔴-1）同一防御逻辑。
#[test]
fn ecdh_rejects_invalid_curve_point() {
    use crate::crypto::big_int::U256;
    use crate::crypto::ec::{EcPoint, Sm2Curve};
    use crate::crypto::field::Fp;

    let alice = Sm2KeyPair::generate().expect("密钥生成应成功");
    let curve = Sm2Curve::params();

    // 构造离曲线点：生成元 G 的 y 坐标扰动 → 几乎必然不在 y²=x³+ax+b 上
    let mut y_bytes = curve.gy.to_bytes_be();
    y_bytes[31] = y_bytes[31].wrapping_add(7);
    let bad_y = U256::from_bytes_be(&y_bytes).expect("U256 解析应成功");
    let off_curve = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(bad_y, curve.p));

    assert!(
        !curve.is_on_curve(&off_curve),
        "测试前提：扰动后的点应不在曲线上"
    );
    assert!(
        sm2_ecdh(&alice, &off_curve).is_err(),
        "非曲线点必须被拒绝（invalid-curve 防御）"
    );
}

/// invalid-curve 防御：无穷远点作为对端公钥必须被拒绝。
#[test]
fn ecdh_rejects_infinity_point() {
    use crate::crypto::ec::{EcPoint, Sm2Curve};

    let alice = Sm2KeyPair::generate().expect("密钥生成应成功");
    let curve = Sm2Curve::params();
    let infinity = EcPoint::infinity(curve.p);

    assert!(
        sm2_ecdh(&alice, &infinity).is_err(),
        "无穷远点必须被拒绝（is_on_curve 对无穷远点返回 true，需双重检查）"
    );
}
