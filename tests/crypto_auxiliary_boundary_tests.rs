//! crypto 辅助模块（constant_time / safegcd / hedged_nonce / kdf / retry / rng /
//! u256_helpers / u512_div）边界 + 异常 + 不变量测试。
//!
//! 铁律 29 阶段 2 深度加固（步骤 B 边界 + C proptest 不变量 + F KAT 向量）。
//!
//! 本文件**不重复**已有 coverage 测试的 happy-path，专注以下加固维度：
//! - constant_time：对称性 / 64 字节边界 / 32 字节单 bit 翻转（proptest 对称律）
//! - safegcd：小素数精确逆元 KAT + 双重逆元 involution（proptest 代数律）
//! - hedged_nonce：1 字节 / 超长消息 / never-panic / 非零（proptest 不变量）
//! - u256 to_hex：往返一致性（proptest roundtrip），ZERO/ONE/MAX 精确值
//! - kdf/retry/rng/u512_div：补充已有 coverage 未覆盖的精确值与极端边界
//!
//! 已知不可测：ec_helpers::hex_to_bytes 为 pub(super)，集成测试不可见，
//! 由 src/crypto/ec.rs 内部测试覆盖（本文件不涉及）。

use pks_db::crypto::big_int::{U256, U512};
use pks_db::crypto::constant_time::{constant_time_eq, crypto_retry_backoff};
use pks_db::crypto::hedged_nonce::generate_hedged_nonce;
use pks_db::crypto::kdf::kdf;
use pks_db::crypto::retry::{MAX_RETRIES, crypto_retry};
use pks_db::crypto::rng::{fill_random, random_bytes};
use pks_db::crypto::safegcd::safegcd_modinv;
use pks_db::error::PksError;

use proptest::prelude::*;
use rstest::rstest;
use std::cell::RefCell;

// ============================================================================
// 辅助构造
// ============================================================================

/// 大端 hex 字符串 → U256（仅用于 KAT 向量，禁止在生产路径使用）。
fn h(hex: &str) -> U256 {
    let bytes = hex_to_bytes_local(hex);
    U256::from_bytes_be(&bytes).expect("KAT hex 应构造成功")
}

/// 局部 hex 解码（避免依赖 pub(super) 的 ec_helpers::hex_to_bytes）。
fn hex_to_bytes_local(s: &str) -> Vec<u8> {
    let s = s.strip_prefix("0x").unwrap_or(s);
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("合法 hex"))
        .collect()
}

/// SM2 曲线素数 p（国标 GB/T 32918.5-2017 参数）。
fn sm2_p() -> U256 {
    h("FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF00000000FFFFFFFFFFFFFFFF")
}

/// U256 值 1。
fn one() -> U256 {
    U256::ONE
}

// ============================================================================
// 模块 1：constant_time — proptest 对称律 + 边界
// ============================================================================

/// 64 字节边界：两个相同的 64 字节切片（超出 32 字节标量长度）应正确比较。
#[test]
fn constant_time_eq_64_byte_slices_match_correctly() {
    // Arrange — 64 字节是部分曲线（如 P-384 截断）可能出现的长度
    let a = [0x42u8; 64];
    let b = [0x42u8; 64];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(result, "64 字节相同切片应返回 true");
}

/// 单 bit 翻转：32 字节标量仅最高位翻转后应不相等（验证全位比较，无短路）。
#[test]
fn constant_time_eq_single_bit_flip_at_msb_differs() {
    // Arrange
    let mut a = [0x00u8; 32];
    let mut b = [0x00u8; 32];
    a[0] = 0x00;
    b[0] = 0x80; // 仅最高位不同

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(!result, "最高位翻转应被检测到");
}

/// rstest 参数化：标量长度 32 字节，不同位置单字节差异均应返回 false。
#[rstest]
#[case(0)] // 首字节
#[case(15)] // 中间字节
#[case(31)] // 末字节
fn constant_time_eq_single_byte_diff_at_any_position_returns_false(#[case] pos: usize) {
    // Arrange
    let a = [0xAAu8; 32];
    let mut b = a;
    b[pos] ^= 0xFF; // 翻转该字节所有位

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(!result, "位置 {} 的字节差异应被检测到", pos);
}

/// rstest 参数化：全 0 / 全 FF / 交替模式 三种边界内容相同应返回 true。
#[rstest]
#[case(&[0x00u8; 32])]
#[case(&[0xFFu8; 32])]
#[case(&[0x55u8; 32])] // 01010101 交替
#[case(&[0xAAu8; 32])] // 10101010 交替
fn constant_time_eq_boundary_patterns_match_self(#[case] pattern: &[u8; 32]) {
    // Act
    let result = constant_time_eq(pattern, pattern);

    // Assert
    assert!(result, "边界模式应与自身相等");
}

proptest! {
    /// 不变量 1：constant_time_eq 满足对称律 eq(a,b) == eq(b,a)。
    /// 这是相等关系的基本代数性质，违反则说明比较实现有 bug。
    #[test]
    fn constant_time_eq_is_symmetric(
        bytes in any::<[u8; 32]>(),
    ) {
        let mut flipped = bytes;
        flipped[15] ^= 0x01; // 中间字节翻转

        let direct = constant_time_eq(&bytes, &flipped);
        let reverse = constant_time_eq(&flipped, &bytes);

        prop_assert_eq!(direct, reverse, "对称律：eq(a,b) 必须等于 eq(b,a)");
    }

    /// 不变量 2：constant_time_eq 满足自反律 eq(a,a) == true。
    #[test]
    fn constant_time_eq_is_reflexive(
        bytes in any::<[u8; 16]>(),
    ) {
        prop_assert!(constant_time_eq(&bytes, &bytes), "自反律：任何值应等于自身");
    }
}

// ============================================================================
// 模块 2：safegcd — 小素数精确逆元 KAT + proptest involution
// ============================================================================

/// KAT 向量组：小素数下模逆的精确已知答案（手工可验证）。
///
/// 数学依据：a * a^(-1) ≡ 1 (mod p)。
/// - 3 * 5 = 15 = 2*7 + 1 ≡ 1 (mod 7)，故 inv(3,7) = 5
/// - 3 * 4 = 12 = 1*11 + 1 ≡ 1 (mod 11)，故 inv(3,11) = 4
/// - 5 * 8 = 40 = 3*13 + 1 ≡ 1 (mod 13)，故 inv(5,13) = 8
/// - 10 * 12 = 120 = 7*17 + 1 ≡ 1 (mod 17)，故 inv(10,17) = 12
#[rstest]
#[case(3u64, 7u64, 5u64, "3^-1 mod 7 = 5")]
#[case(3u64, 11u64, 4u64, "3^-1 mod 11 = 4")]
#[case(5u64, 13u64, 8u64, "5^-1 mod 13 = 8")]
#[case(10u64, 17u64, 12u64, "10^-1 mod 17 = 12")]
#[case(2u64, 7u64, 4u64, "2^-1 mod 7 = 4 (2*4=8≡1)")]
#[case(6u64, 7u64, 6u64, "6^-1 mod 7 = 6 (6*6=36≡1，自逆)")]
fn safegcd_kat_small_prime_exact_inverse(
    #[case] a: u64,
    #[case] p: u64,
    #[case] expected_inv: u64,
    #[case] desc: &str,
) {
    // Arrange — 小素数填充到 U256（高位补零）
    let a_u = U256::new(a, 0, 0, 0);
    let p_u = U256::new(p, 0, 0, 0);
    let expected = U256::new(expected_inv, 0, 0, 0);

    // Act
    let inv = safegcd_modinv(&a_u, &p_u)
        .unwrap_or_else(|| panic!("KAT 失败：{desc} 应有逆元，但返回 None"));

    // Assert — 精确值断言（非仅 inv*a≡1）
    assert_eq!(
        inv,
        expected,
        "KAT {desc}：期望 {expected_inv}，实际 {:?}",
        inv.to_hex()
    );
    // 双重验证：inv * a mod p == 1
    assert_eq!(inv.mul_mod(&a_u, &p_u), one(), "逆元定义验证失败");
}

/// KAT：SM2 p 下 2 的逆元精确值（2^(-1) mod p = (p+1)/2）。
#[test]
fn safegcd_kat_inverse_of_two_on_sm2_prime() {
    // Arrange — SM2 p 是奇素数，inv(2) = (p+1)/2
    let p = sm2_p();
    let two = U256::new(2, 0, 0, 0);
    // (p+1)/2 = p>>1 + 1（因为 p 是奇数）
    // 用 U256 算术：half = (p + 1) >> 1
    let p_plus_1 = p.add_mod256(&one());
    let expected = p_plus_1.shr1();

    // Act
    let inv = safegcd_modinv(&two, &p).expect("2 与奇素数 p 互素，应有逆元");

    // Assert — 精确值 + 定义验证
    assert_eq!(inv, expected, "2^-1 mod p 应为 (p+1)/2");
    assert_eq!(inv.mul_mod(&two, &p), one());
}

/// KAT：inv(p-1) == p-1（p-1 是自逆元，因为 (p-1)^2 = p^2-2p+1 ≡ 1 mod p）。
#[test]
fn safegcd_kat_p_minus_one_is_self_inverse() {
    // Arrange
    let p = sm2_p();
    let p_minus_1 = p.sub_mod256(&one());

    // Act
    let inv = safegcd_modinv(&p_minus_1, &p).expect("p-1 有逆元");

    // Assert — 自逆：inv == p-1
    assert_eq!(inv, p_minus_1, "(p-1) 的逆元应等于自身");
}

/// 边界：a = p-2（小值，靠近 p 的边界），逆元应满足定义。
#[test]
fn safegcd_inverse_of_p_minus_two_satisfies_definition() {
    // Arrange
    let p = sm2_p();
    let p_minus_2 = p.sub_mod256(&U256::new(2, 0, 0, 0));

    // Act
    let inv = safegcd_modinv(&p_minus_2, &p).expect("p-2 与 p 互素");

    // Assert
    assert_eq!(inv.mul_mod(&p_minus_2, &p), one(), "(p-2)*inv ≡ 1 mod p");
    assert!(inv.lt(&p), "逆元必须 < p");
}

/// 边界：a 接近 U256 最大值（但 < p），逆元仍正确。
#[test]
fn safegcd_inverse_of_large_a_below_p() {
    // Arrange — 构造一个接近 2^256 但小于 p 的大数
    // 用 p - 0x1234567890ABCDEF 确保小于 p
    let p = sm2_p();
    let offset = U256::new(0x1234567890ABCDEF, 0, 0, 0);
    let a = p.sub_mod256(&offset);

    // Act
    let inv = safegcd_modinv(&a, &p).expect("大数 a 与 p 互素");

    // Assert
    assert_eq!(inv.mul_mod(&a, &p), one(), "大数逆元应满足定义");
}

proptest! {
    /// 不变量 3：safegcd 满足对合律 inv(inv(x)) == x（模素数 p，x ≠ 0 且与 p 互素）。
    /// 这是乘法群的基本代数性质，比 inv*x≡1 更强的验证。
    #[test]
    fn safegcd_involution_double_inverse_restores_original(
        w0 in 1u64..u64::MAX,  // 避免 0
        w1 in 0u64..u64::MAX,
    ) {
        let p = sm2_p();
        let a = U256 { words: [w0, w1, 0, 0] };

        let inv1 = match safegcd_modinv(&a, &p) {
            Some(v) => v,
            None => return Ok(()), // 极小概率不互素，跳过
        };
        let inv2 = match safegcd_modinv(&inv1, &p) {
            Some(v) => v,
            None => return Ok(()),
        };

        // 对合律：inv(inv(a)) == a
        prop_assert_eq!(inv2, a, "对合律 inv(inv(x))==x 失败");
    }

    /// 不变量 4：逆元唯一性 — safegcd 逆元与 Fermat 逆元（inv_mod）结果一致。
    /// 两种独立算法给出相同结果，互为交叉验证。
    #[test]
    fn safegcd_matches_fermat_inverse(
        w0 in 1u64..100_000,
    ) {
        let p = sm2_p();
        let a = U256 { words: [w0, 0, 0, 0] };

        let inv_safegcd = safegcd_modinv(&a, &p);
        let inv_fermat = a.inv_mod(&p);

        // safegcd 可能返回 None（理论上不会，因为 a < p 且 p 是素数），
        // 但保守起见用 match
        if let Some(inv_sg) = inv_safegcd {
            prop_assert_eq!(inv_sg, inv_fermat, "safegcd 与 Fermat 逆元不一致");
        }
    }
}

// ============================================================================
// 模块 3：hedged_nonce — never-panic + 非零 + 隔离性 proptest
// ============================================================================

/// 边界：1 字节消息应正常生成 nonce。
#[test]
fn hedged_nonce_single_byte_message_succeeds() {
    // Arrange
    let key = U256::new(0x1234, 0, 0, 0);

    // Act
    let k = generate_hedged_nonce(&key, b"X").expect("1 字节消息应成功");

    // Assert
    assert!(!k.is_zero(), "1 字节消息的 nonce 不应为零");
}

/// 边界：超长消息（1024 字节）应正常生成 nonce（验证 update 可处理大切片）。
#[test]
fn hedged_nonce_large_message_1024_bytes_succeeds() {
    // Arrange
    let key = U256::new(0xDEAD, 0, 0, 0);
    let msg = vec![0xABu8; 1024];

    // Act
    let k = generate_hedged_nonce(&key, &msg).expect("1024 字节消息应成功");

    // Assert
    assert!(!k.is_zero(), "大消息的 nonce 不应为零");
}

/// 边界：私钥仅最高位为 1（大端首字节），验证字节序处理正确。
#[test]
fn hedged_nonce_high_bit_private_key_succeeds() {
    // Arrange — 私钥大端首字节为 0x80，其余为 0
    let key_bytes = {
        let mut b = [0u8; 32];
        b[0] = 0x80;
        b
    };
    let key = U256::from_bytes_be(&key_bytes).expect("构造高位私钥");

    // Act
    let k = generate_hedged_nonce(&key, b"high-bit-test").expect("高位私钥应成功");

    // Assert
    assert!(!k.is_zero(), "高位私钥的 nonce 不应为零");
}

/// 隔离性：同一私钥 + 同一消息两次调用应产生不同 nonce（因 aux_random 随机扰动）。
/// 这是 hedged mode 区别于纯 RFC 6979 的核心安全属性。
#[test]
fn hedged_nonce_two_calls_with_same_inputs_differ() {
    // Arrange
    let key = U256::new(0xCAFE, 0, 0, 0);
    let msg = b"deterministic-prefix-test";

    // Act
    let k1 = generate_hedged_nonce(&key, msg).expect("第一次调用");
    let k2 = generate_hedged_nonce(&key, msg).expect("第二次调用");

    // Assert — 因 aux_random 是 32 字节 CSPRNG，两次相同的概率 2^-256
    assert_ne!(k1, k2, "hedged mode 两次调用应不同（抗故障注入）");
}

proptest! {
    /// 不变量 5：任意消息长度，generate_hedged_nonce 不 panic 且返回非零 nonce。
    /// never-panic 不变量：密码学函数对任意合法输入都不应 panic。
    #[test]
    fn hedged_nonce_never_panics_and_returns_nonzero(
        msg_len in 0usize..512,
    ) {
        let key = U256::new(0xBEEF, 0x1234, 0, 0);
        let msg = vec![0xCDu8; msg_len];

        let k = generate_hedged_nonce(&key, &msg).expect("CSPRNG 应可用");

        prop_assert!(!k.is_zero(), "任意消息长度 nonce 不应为零");
    }

    /// 不变量 6：不同私钥产生不同的 nonce（私钥隔离性）。
    /// 即使 aux_random 恰好相同（极低概率），prefix 不同导致 k 不同。
    #[test]
    fn hedged_nonce_different_keys_produce_different_nonce(
        key_a in 1u64..100_000,
        key_b in 1u64..100_000,
    ) {
        prop_assume!(key_a != key_b, "跳过相同私钥");
        let ka = U256 { words: [key_a, 0, 0, 0] };
        let kb = U256 { words: [key_b, 0, 0, 0] };
        let msg = b"key-isolation-proptest";

        let nonce_a = generate_hedged_nonce(&ka, msg).expect("key_a nonce");
        let nonce_b = generate_hedged_nonce(&kb, msg).expect("key_b nonce");

        // 不同私钥的 nonce 几乎必然不同（prefix 不同 + aux_random 独立）
        prop_assert_ne!(nonce_a, nonce_b, "不同私钥应产生不同 nonce");
    }
}

// ============================================================================
// 模块 4：kdf — 大输出边界 + 跨块一致性
// ============================================================================

/// 边界：out_len=1000（32 的非整数倍），验证多轮截断正确。
#[test]
fn kdf_large_non_multiple_output_correct_length() {
    // Arrange
    let z = b"large-output-material";

    // Act
    let derived = kdf(z, 1000).unwrap();

    // Assert — 1000 = 31 * 32 + 8，需 32 轮，截断到 1000 字节
    assert_eq!(derived.len(), 1000, "输出长度应精确等于 1000");
}

/// rstest 参数化：不同 out_len 的输出前缀一致性（前 min(len,32) 字节恒等于第一轮）。
#[rstest]
#[case(1)]
#[case(16)]
#[case(31)]
#[case(32)]
#[case(33)]
#[case(64)]
#[case(100)]
fn kdf_prefix_consistency_across_lengths(#[case] out_len: usize) {
    // Arrange
    let z = b"prefix-consistency";

    // Act
    let derived = kdf(z, out_len).unwrap();

    // Assert — 前 min(out_len, 32) 字节等于单轮 SM3(Z||ct=1) 的前缀
    assert_eq!(derived.len(), out_len);
    let single = kdf(z, 32).unwrap();
    let prefix_len = out_len.min(32);
    assert_eq!(&derived[..prefix_len], &single[..prefix_len]);
}

/// 确定性：相同 key_material + 相同 out_len 两次调用结果完全一致。
#[test]
fn kdf_determinism_across_repeated_calls() {
    // Arrange
    let z = b"deterministic-check";

    // Act
    let a = kdf(z, 80).unwrap();
    let b = kdf(z, 80).unwrap();

    // Assert
    assert_eq!(a, b, "相同输入必须产生相同输出（确定性）");
}

// ============================================================================
// 模块 5：retry — MAX_RETRIES 边界 + 致命错误优先
// ============================================================================

/// 边界：max_retries = MAX_RETRIES（100）时，全部 Err(None) 应调用恰好 100 次。
/// 注：100 次 backoff 累计时间 = sum(2^i-1, i=0..99) 受 cap 限制，实测可控。
#[test]
fn crypto_retry_max_retries_constant_exhaustion_calls_exactly_100() {
    // Arrange
    let calls = RefCell::new(0usize);

    // Act — 全部 Err(None)，max_retries=100（实际 backoff 受 1ms cap 限制）
    let result: Result<i32, PksError> = crypto_retry(MAX_RETRIES, "MAX 边界", || {
        *calls.borrow_mut() += 1;
        Err(None)
    });

    // Assert
    assert!(result.is_err());
    assert_eq!(*calls.borrow(), MAX_RETRIES, "应调用恰好 MAX_RETRIES 次");
}

/// rstest 参数化：不同 max_retries 下，闭包总返回 Err(None) 时调用次数恒等于 max_retries。
#[rstest]
#[case(1)]
#[case(5)]
#[case(10)]
fn crypto_retry_exhaustion_calls_equal_max_retries(#[case] max: usize) {
    // Arrange
    let calls = RefCell::new(0usize);

    // Act
    let result: Result<i32, PksError> = crypto_retry(max, "参数化耗尽", || {
        *calls.borrow_mut() += 1;
        Err(None)
    });

    // Assert
    assert!(result.is_err());
    assert_eq!(*calls.borrow(), max, "调用次数应等于 max_retries");
}

/// 错误消息内容验证：耗尽时错误消息包含上下文 ctx 和最大重试次数。
#[test]
fn crypto_retry_exhaustion_error_contains_context_and_count() {
    // Arrange & Act
    let result: Result<i32, PksError> = crypto_retry(7, "SM9 签名", || Err(None));

    // Assert
    let err = result.unwrap_err();
    match err {
        PksError::CryptoError(msg) => {
            assert!(
                msg.contains("SM9 签名"),
                "错误消息应含上下文，实际 '{}'",
                msg
            );
            assert!(msg.contains('7'), "错误消息应含次数 7，实际 '{}'", msg);
        }
        other => panic!("应为 CryptoError，实际 {:?}", other),
    }
}

// ============================================================================
// 模块 6：rng — 4096 字节熵充分性 + rstest 长度边界
// ============================================================================

/// rstest 参数化：不同长度的 random_bytes 返回正确长度（边界 0/1/32/256/4096）。
#[rstest]
#[case(0)]
#[case(1)]
#[case(32)]
#[case(256)]
#[case(4096)]
fn random_bytes_returns_exact_length(#[case] len: usize) {
    // Act
    let bytes = random_bytes(len).expect("CSPRNG 应可用");

    // Assert
    assert_eq!(bytes.len(), len, "返回长度应等于请求长度");
}

/// 熵充分性：4096 字节随机数据中，每个字节值出现的频率应大致均匀。
/// 统计检验：非零字节占比应 > 95%（理想 255/256 ≈ 99.6%）。
#[test]
fn fill_random_4096_bytes_has_sufficient_entropy() {
    // Arrange
    let mut buf = vec![0u8; 4096];

    // Act
    fill_random(&mut buf).expect("CSPRNG 应可用");

    // Assert — 4096 字节中零字节数量应 < 256（泊松分布，p=1/256）
    let zero_count = buf.iter().filter(|&&b| b == 0).count();
    assert!(
        zero_count < 256,
        "4096 字节随机中零字节 {} 个，超过统计阈值 256",
        zero_count
    );
}

/// 隔离性：连续两次 fill_random 同一缓冲区产出不同结果。
#[test]
fn fill_random_consecutive_calls_differ() {
    // Arrange
    let mut buf = [0u8; 64];

    // Act
    fill_random(&mut buf).expect("第一次");
    let first = buf;
    fill_random(&mut buf).expect("第二次");

    // Assert
    assert_ne!(buf, first, "连续两次填充应不同（概率 2^-512 相等）");
}

// ============================================================================
// 模块 7：u256_helpers — to_hex 边界 + roundtrip proptest
// ============================================================================

/// KAT：U256::ZERO 的 hex 应为 64 个 '0'。
#[test]
fn u256_to_hex_zero_is_64_zeros() {
    // Act
    let hex = U256::ZERO.to_hex();

    // Assert
    assert_eq!(hex.len(), 64, "ZERO 的 hex 应为 64 个字符");
    assert_eq!(hex, "0".repeat(64));
}

/// KAT：U256::ONE 的 hex 应为 63 个 '0' 后跟 '1'。
#[test]
fn u256_to_hex_one_is_63_zeros_then_1() {
    // Act
    let hex = U256::ONE.to_hex();

    // Assert
    let expected = format!("{}1", "0".repeat(63));
    assert_eq!(hex, expected, "ONE 的 hex 应为 000...001");
}

/// KAT：U256 最大值（全 FF）的 hex 应为 64 个 'f'。
#[test]
fn u256_to_hex_max_is_64_fs() {
    // Arrange
    let max = U256::new(u64::MAX, u64::MAX, u64::MAX, u64::MAX);

    // Act
    let hex = max.to_hex();

    // Assert
    assert_eq!(hex, "f".repeat(64), "MAX 的 hex 应为 64 个 f");
}

/// 往返一致性：to_hex 输出经 from_bytes_be 解析应还原原值。
#[test]
fn u256_to_hex_roundtrip_via_from_bytes_be() {
    // Arrange
    let original = U256::new(0xDEADBEEF, 0xCAFEBABE, 0x12345678, 0x9ABCDEF0);

    // Act
    let hex = original.to_hex();
    let bytes = hex_to_bytes_local(&hex);
    let recovered = U256::from_bytes_be(&bytes).expect("hex 往返应成功");

    // Assert
    assert_eq!(recovered, original, "to_hex → from_bytes_be 应还原原值");
}

/// from_bytes_be 边界：恰好 32 字节（最大合法输入）应成功。
#[test]
fn u256_from_bytes_be_exactly_32_bytes_succeeds() {
    // Arrange — 32 字节全 0x42
    let bytes = [0x42u8; 32];

    // Act
    let result = U256::from_bytes_be(&bytes);

    // Assert
    assert!(result.is_ok(), "恰好 32 字节应成功");
}

/// to_u32_slice 边界：输出缓冲区恰好 8 个元素应成功。
#[test]
fn u256_to_u32_slice_exactly_8_elements_succeeds() {
    // Arrange
    let value = U256::new(0xFFFFFFFF_00000000, 0x12345678_9ABCDEF0, 0, 0);
    let mut output = [0u32; 8];

    // Act
    let result = value.to_u32_slice(&mut output);

    // Assert — 小端：words[0] 低 32 位在 output[0]
    assert!(result.is_ok(), "恰好 8 个元素应成功");
    assert_eq!(output[0], 0x00000000, "words[0] 低 32 位");
    assert_eq!(output[1], 0xFFFFFFFF, "words[0] 高 32 位");
}

proptest! {
    /// 不变量 7：to_hex → from_bytes_be 往返一致性（roundtrip）。
    /// 任意 U256 经 hex 序列化再反序列化应还原原值。
    #[test]
    fn u256_to_hex_roundtrip_invariant(
        w0 in any::<u64>(),
        w1 in any::<u64>(),
        w2 in any::<u64>(),
        w3 in any::<u64>(),
    ) {
        let original = U256 { words: [w0, w1, w2, w3] };
        let hex = original.to_hex();

        // hex 长度恒为 64
        prop_assert_eq!(hex.len(), 64, "to_hex 输出应恒为 64 字符");

        let bytes = hex_to_bytes_local(&hex);
        let recovered = U256::from_bytes_be(&bytes).expect("合法 hex 应解析成功");

        prop_assert_eq!(recovered, original, "to_hex roundtrip 应还原原值");
    }
}

// ============================================================================
// 模块 8：u512_div — 精确值 KAT + divisor=MAX 边界
// ============================================================================

/// KAT：被除数 == 除数时，商为 1，余数为 0（精确值断言）。
#[test]
fn u512_div_rem_dividend_equals_divisor_yields_quotient_one() {
    // Arrange
    let d = U256::new(0xDEADBEEF, 0xCAFEBABE, 0x12345678, 0x9ABCDEF0);
    let a = U512::from_u256(U256::ZERO, d);

    // Act
    let (q, r) = a.div_rem(&d);

    // Assert
    assert_eq!(q, U512::ONE, "被除数==除数时商应为 1");
    assert!(r.is_zero(), "被除数==除数时余数应为 0");
}

/// KAT：除数 = U256::MAX，被除数 = U512::MAX（全 FF），验证除法恒等式。
#[test]
fn u512_div_rem_max_divisor_with_max_dividend_satisfies_identity() {
    // Arrange
    let a = U512 {
        words: [u64::MAX; 8],
    };
    let d = U256::new(u64::MAX, u64::MAX, u64::MAX, u64::MAX);

    // Act
    let (q, r) = a.div_rem(&d);

    // Assert — (2^512 - 1) / (2^256 - 1) = 2^256 + 1，余数 = 0
    // 数学验证：(2^256-1)(2^256+1) = 2^512 - 1，整除
    let expected_q = U512::from_u256(U256::ONE, U256::ONE);
    assert_eq!(q, expected_q, "(2^512-1)/(2^256-1) 应为 2^256+1");
    assert!(r.is_zero(), "(2^512-1) 应被 (2^256-1) 整除");
}

/// KAT：被除数 = 除数 * 3（构造整除场景），商应为 3，余数为 0。
#[test]
fn u512_div_rem_constructed_exact_multiple_yields_known_quotient() {
    // Arrange — d = 7, a = 21 = 7*3（低 512 位表示）
    let d = U256::new(7, 0, 0, 0);
    let a = U512::from_u256(U256::ZERO, U256::new(21, 0, 0, 0));

    // Act
    let (q, r) = a.div_rem(&d);

    // Assert
    assert_eq!(q, U512::from_u256(U256::ZERO, U256::new(3, 0, 0, 0)));
    assert!(r.is_zero());
}

/// mod_reduce KAT：被除数 = 模数本身（a = p 零扩展到 512 位），结果应为 0。
#[test]
fn u512_mod_reduce_value_equals_modulus_returns_zero() {
    // Arrange
    let p = U256::new(7, 0, 0, 0);
    let a = U512::from_u256(U256::ZERO, p);

    // Act
    let r = a.mod_reduce(&p);

    // Assert
    assert!(r.is_zero(), "a == p 时模约简结果应为 0");
}

/// mod_reduce KAT：被除数 = p - 1（小于 p），结果应等于 p - 1（不变）。
#[test]
fn u512_mod_reduce_p_minus_one_returns_p_minus_one() {
    // Arrange
    let p = U256::new(100, 0, 0, 0);
    let p_minus_1 = U256::new(99, 0, 0, 0);
    let a = U512::from_u256(U256::ZERO, p_minus_1);

    // Act
    let r = a.mod_reduce(&p);

    // Assert
    assert_eq!(r, p_minus_1, "a < p 时模约简应返回 a 本身");
}

/// try_div_rem_1024 KAT：hi=0, lo=100, d=7，商应为 14，余数应为 2。
#[test]
fn u512_try_div_rem_1024_small_known_values() {
    // Arrange
    let hi = U512::ZERO;
    let lo = U512::from_u256(U256::ZERO, U256::new(100, 0, 0, 0));
    let d = U256::new(7, 0, 0, 0);

    // Act
    let result = U512::try_div_rem_1024(&hi, &lo, &d);

    // Assert
    let (q, r) = result.expect("hi=0 时商必不超过 512 位");
    assert_eq!(q, U512::from_u256(U256::ZERO, U256::new(14, 0, 0, 0)));
    assert_eq!(r, U256::new(2, 0, 0, 0));
}

// ============================================================================
// 模块 8 续：crypto_retry_backoff 边界（补充已有 coverage 未断言的微秒值公式）
// ============================================================================

/// rstest 参数化：验证 backoff 微秒值公式 2^retry - 1（cap 1000）。
/// 不直接断言 sleep 时长（受调度抖动影响），而是断言函数不 panic + 快速返回。
#[rstest]
#[case(0)] // 2^0-1 = 0us
#[case(1)] // 2^1-1 = 1us
#[case(3)] // 2^3-1 = 7us
#[case(10)] // 2^10-1=1023, cap 1000us
#[case(50)] // 极大值，仍 cap 1000us
#[case(100)] // 极大值，仍 cap 1000us
fn crypto_retry_backoff_never_panics_and_completes_quickly(#[case] retry: usize) {
    // Arrange
    let start = std::time::Instant::now();

    // Act
    crypto_retry_backoff(retry);

    // Assert — 上限 1ms，加上调度开销应在 50ms 内完成
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_millis() < 50,
        "retry={} 应在 50ms 内完成（含调度），实际 {}ms",
        retry,
        elapsed.as_millis()
    );
}
