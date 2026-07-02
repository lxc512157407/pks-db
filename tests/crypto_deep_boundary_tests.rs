//! crypto 深层模块边界值与异常值测试（铁律 29 阶段 2 深度加固）
//!
//! 覆盖模块：kdf / constant_time / retry / hedged_nonce / rng / safegcd / ec
//! 测试维度：步骤 B（边界值）+ 步骤 F（密码学 KAT）+ 步骤 G（错误路径）+ 步骤 C（proptest 不变量）

use pks_db::crypto::big_int::U256;
use pks_db::crypto::constant_time::{constant_time_eq, crypto_retry_backoff};
use pks_db::crypto::ec::{EcPoint, Sm2Curve};
use pks_db::crypto::hedged_nonce::generate_hedged_nonce;
use pks_db::crypto::kdf::kdf;
use pks_db::crypto::retry::{crypto_retry, MAX_RETRIES};
use pks_db::crypto::rng::{fill_random, random_bytes};
use pks_db::crypto::safegcd::safegcd_modinv;
use pks_db::crypto::sm3::Sm3Hash;
use pks_db::error::PksError;

use proptest::prelude::*;
use std::time::Instant;

// ===========================================================================
// kdf.rs — SM3 计数器模式密钥派生
// ===========================================================================

/// 验证空密钥材料 + out_len=0 返回空 Vec（零轮 SM3，循环不执行）
#[test]
fn kdf_empty_material_zero_len_returns_empty_vec() {
    // Arrange
    let key_material: &[u8] = b"";

    // Act
    let out = kdf(key_material, 0);

    // Assert
    assert!(out.is_empty(), "out_len=0 应返回空 Vec，实际长度 {}", out.len());
}

/// 验证空密钥材料 + out_len=32 返回恰好 32 字节（单轮 SM3）
#[test]
fn kdf_empty_material_len32_returns_32_bytes() {
    // Arrange
    let key_material: &[u8] = b"";

    // Act
    let out = kdf(key_material, 32);

    // Assert
    assert_eq!(out.len(), 32, "out_len=32 应返回恰好 32 字节");
}

/// 验证 out_len=1 时截断正确（一轮 SM3 后只取首字节）
#[test]
fn kdf_len1_truncates_single_round_correctly() {
    // Arrange — 独立计算期望值：SM3(key_material || counter_be=1)
    let key_material: &[u8] = b"\x01\x02\x03";
    let mut input = Vec::new();
    input.extend_from_slice(key_material);
    input.extend_from_slice(&1u32.to_be_bytes());
    let expected_full = Sm3Hash::hash(&input);

    // Act
    let out = kdf(key_material, 1);

    // Assert — 截断到首字节，必须与独立计算的完整哈希首字节一致
    assert_eq!(out.len(), 1, "out_len=1 应返回 1 字节");
    assert_eq!(
        out[0], expected_full[0],
        "截断后的首字节必须与 SM3 输出首字节一致"
    );
}

/// 验证 out_len=33 跨轮（2 轮 SM3）后截断到 33 字节
#[test]
fn kdf_len33_crosses_round_boundary_and_truncates() {
    // Arrange — 独立计算两轮哈希并拼接
    let key_material: &[u8] = b"shared-secret";
    let mut combined = Vec::new();
    for counter in 1u32..=2 {
        let mut input = Vec::new();
        input.extend_from_slice(key_material);
        input.extend_from_slice(&counter.to_be_bytes());
        combined.extend_from_slice(&Sm3Hash::hash(&input));
    }

    // Act
    let out = kdf(key_material, 33);

    // Assert — 必须等于拼接结果的前 33 字节
    assert_eq!(out.len(), 33, "out_len=33 应返回 33 字节");
    assert_eq!(&out[..], &combined[..33], "跨轮截断必须与独立拼接结果一致");
}

/// 验证 out_len=64 恰好两轮，无截断（64 = 2 × 32）
#[test]
fn kdf_len64_exactly_two_rounds_no_truncation() {
    // Arrange
    let key_material: &[u8] = b"kdf-test-material";
    let mut expected = Vec::new();
    for counter in 1u32..=2 {
        let mut input = Vec::new();
        input.extend_from_slice(key_material);
        input.extend_from_slice(&counter.to_be_bytes());
        expected.extend_from_slice(&Sm3Hash::hash(&input));
    }

    // Act
    let out = kdf(key_material, 64);

    // Assert
    assert_eq!(out.len(), 64, "out_len=64 应返回 64 字节");
    assert_eq!(&out[..], &expected[..], "恰好两轮应无截断");
}

/// 验证大输出 out_len=1000 不 panic 且长度正确
#[test]
fn kdf_len1000_large_output_no_panic() {
    // Arrange
    let key_material: &[u8] = b"large-output-test";

    // Act
    let out = kdf(key_material, 1000);

    // Assert
    assert_eq!(out.len(), 1000, "大输出应返回指定长度");
}

/// 验证确定性：相同输入两次调用结果完全相同
#[test]
fn kdf_same_input_produces_identical_output() {
    // Arrange
    let key_material: &[u8] = b"deterministic-input";

    // Act
    let out1 = kdf(key_material, 48);
    let out2 = kdf(key_material, 48);

    // Assert
    assert_eq!(out1, out2, "相同输入必须产生相同输出（确定性 KDF）");
}

/// KAT：验证 KDF 内部计数器采用大端序拼接，且 counter 从 1 起步（GB/T 32918.4 KDF 构造）
#[test]
fn kdf_counter_encoding_matches_big_endian_from_one() {
    // Arrange — 手工构造期望：counter=1 的大端 4 字节 + key_material
    let key_material: &[u8] = b"KAT";
    let mut expected_input = Vec::new();
    expected_input.extend_from_slice(key_material);
    expected_input.extend_from_slice(&1u32.to_be_bytes()); // 大端，起始=1
    let expected_hash = Sm3Hash::hash(&expected_input);

    // Act
    let out = kdf(key_material, 32);

    // Assert — 首轮输出必须与 SM3(key || 0x00000001) 完全一致
    assert_eq!(
        &out[..],
        &expected_hash[..],
        "KDF 首轮必须为 SM3(key_material || counter_be=1)"
    );
}

// ===========================================================================
// constant_time.rs — 常量时间比较 + 重试退避
// ===========================================================================

/// 验证相同内容的两个切片返回 true
#[test]
fn constant_time_eq_identical_content_returns_true() {
    // Arrange
    let a = [0xde, 0xad, 0xbe, 0xef];
    let b = [0xde, 0xad, 0xbe, 0xef];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(result, "相同内容必须返回 true");
}

/// 验证仅 1 bit 差异即返回 false（高位翻转）
#[test]
fn constant_time_eq_single_bit_difference_returns_false() {
    // Arrange — 仅最高位不同
    let a = [0x00u8; 32];
    let mut b = [0x00u8; 32];
    b[0] = 0x80; // 单 bit 差异

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(!result, "1 bit 差异必须返回 false");
}

/// 验证不同长度的两个切片返回 false
#[test]
fn constant_time_eq_different_lengths_returns_false() {
    // Arrange
    let a = [0u8; 16];
    let b = [0u8; 32];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(!result, "不同长度必须返回 false");
}

/// 验证两个空切片比较返回 true（边界：长度为 0）
#[test]
fn constant_time_eq_empty_vs_empty_returns_true() {
    // Arrange
    let a: [u8; 0] = [];
    let b: [u8; 0] = [];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(result, "空切片 vs 空切片应返回 true");
}

/// 验证单字节极值差异 0xFF vs 0x00 返回 false
#[test]
fn constant_time_eq_single_byte_max_vs_zero_returns_false() {
    // Arrange
    let a = [0xFFu8];
    let b = [0x00u8];

    // Act
    let result = constant_time_eq(&a, &b);

    // Assert
    assert!(!result, "0xFF vs 0x00 必须返回 false");
}

/// 验证 crypto_retry_backoff(0) 不触发 sleep（micros=0，几乎瞬时返回）
#[test]
fn crypto_retry_backoff_zero_does_not_sleep() {
    // Arrange
    let start = Instant::now();

    // Act
    crypto_retry_backoff(0);
    let elapsed = start.elapsed();

    // Assert — micros=0 不 sleep，应在远小于 1ms 内返回（留足 CI 抖动余量）
    assert!(
        elapsed.as_millis() < 50,
        "retry=0 (micros=0) 不应 sleep，实际耗时 {:?}",
        elapsed
    );
}

/// 验证 crypto_retry_backoff(10) 大值饱和到 1000us 不溢出 panic
#[test]
fn crypto_retry_backoff_ten_saturates_without_overflow() {
    // Arrange — 2^10 - 1 = 1023，min(1023, 1000) = 1000us

    // Act / Assert — 不应 panic，应正常返回
    crypto_retry_backoff(10);
}

/// 验证 crypto_retry_backoff(100) 极大重试次数饱和后不 panic
#[test]
fn crypto_retry_backoff_huge_retry_does_not_panic() {
    // Arrange — 2^100 经 saturating_pow 饱和，再 min(1000) 限制

    // Act / Assert
    crypto_retry_backoff(100);
}

/// 验证 crypto_retry_backoff(usize::MAX) 极端边界不 panic
#[test]
fn crypto_retry_backoff_usize_max_does_not_panic() {
    // Arrange — retry as u32 截断后 saturating_pow 仍不溢出

    // Act / Assert
    crypto_retry_backoff(usize::MAX);
}

// ===========================================================================
// retry.rs — crypto_retry 统一重试逻辑
// ===========================================================================

/// 验证首次即成功时直接返回 Ok 值
#[test]
fn crypto_retry_succeeds_on_first_attempt() {
    // Arrange
    let mut called = 0;

    // Act
    let result: Result<u32, PksError> = crypto_retry(3, "测试", || {
        called += 1;
        Ok(42)
    });

    // Assert
    assert_eq!(result.unwrap(), 42, "首次成功应返回 Ok(42)");
    assert_eq!(called, 1, "首次成功应只调用闭包 1 次");
}

/// 验证 Err(None)（可重试）若干次后成功
#[test]
fn crypto_retry_recovers_after_transient_failures() {
    // Arrange
    let mut attempt = 0;

    // Act
    let result: Result<u32, PksError> = crypto_retry(5, "测试", || {
        attempt += 1;
        if attempt < 3 {
            Err(None) // 前 2 次可重试
        } else {
            Ok(7)
        }
    });

    // Assert
    assert_eq!(result.unwrap(), 7, "第 3 次应成功");
    assert_eq!(attempt, 3, "应重试到第 3 次");
}

/// 验证 Err(Some(致命错误)) 立即返回该错误，不重试
#[test]
fn crypto_retry_fatal_error_returns_immediately_without_retry() {
    // Arrange
    let mut called = 0;

    // Act
    let result: Result<u32, PksError> = crypto_retry(5, "测试", || {
        called += 1;
        Err(Some(PksError::CryptoError("致命错误".to_string())))
    });

    // Assert
    let err = result.expect_err("致命错误应立即返回");
    assert!(matches!(err, PksError::CryptoError(_)), "应为 CryptoError");
    assert_eq!(called, 1, "致命错误应只调用 1 次，不重试");
}

/// 验证重试耗尽返回 CryptoError，且消息包含上下文 ctx
#[test]
fn crypto_retry_exhausted_returns_error_with_context() {
    // Arrange
    let ctx = "SM2 签名";

    // Act
    let result: Result<u32, PksError> = crypto_retry(2, ctx, || Err(None));

    // Assert
    let err = result.expect_err("耗尽重试应返回错误");
    match err {
        PksError::CryptoError(msg) => {
            assert!(
                msg.contains(ctx),
                "错误消息应包含上下文 '{}'，实际：{}",
                ctx,
                msg
            );
            assert!(
                msg.contains('2'),
                "错误消息应包含最大重试次数，实际：{}",
                msg
            );
        }
        other => panic!("期望 CryptoError，实际 {other:?}"),
    }
}

/// 验证 max_retries=0 时立即返回错误（边界：无重试机会）
#[test]
fn crypto_retry_zero_max_retries_returns_error_immediately() {
    // Arrange
    let mut called = 0;

    // Act
    let result: Result<u32, PksError> = crypto_retry(0, "零重试", || {
        called += 1;
        Ok(1)
    });

    // Assert — 循环 0..0 不执行，闭包不应被调用
    assert!(result.is_err(), "max_retries=0 应返回错误");
    assert_eq!(called, 0, "max_retries=0 时闭包不应被调用");
}

/// 验证 MAX_RETRIES 常量为预期值 100
#[test]
fn crypto_retry_max_retries_constant_is_100() {
    // Assert
    assert_eq!(MAX_RETRIES, 100, "默认最大重试次数应为 100");
}

// ===========================================================================
// hedged_nonce.rs — 确定性 + 随机扰动 nonce 生成
// ===========================================================================

/// 验证 hedged nonce 返回非零 U256（k=0 被 ONE 替换）
#[test]
fn hedged_nonce_returns_nonzero_value() {
    // Arrange
    let priv_key = U256::new(0x12345678, 0, 0, 0);
    let message = b"sign-this-message";

    // Act
    let k = generate_hedged_nonce(&priv_key, message).expect("CSPRNG 可用时 nonce 生成应成功");

    // Assert
    assert!(!k.is_zero(), "hedged nonce 必须非零（k=0 被替换为 ONE）");
}

/// 验证 hedged nonce 因随机扰动，两次调用结果不同（抗故障注入属性）
#[test]
fn hedged_nonce_differs_across_calls_due_to_random_aux() {
    // Arrange
    let priv_key = U256::new(0xABCDEF, 0, 0, 0);
    let message = b"same-message";

    // Act
    let k1 = generate_hedged_nonce(&priv_key, message).expect("第一次生成成功");
    let k2 = generate_hedged_nonce(&priv_key, message).expect("第二次生成成功");

    // Assert — aux_random 为 CSPRNG 输出，两次不同的概率 ≈ 1 - 2^-256
    assert_ne!(k1, k2, "两次调用应因随机扰动而不同");
}

/// 验证空消息也能生成合法非零 nonce（边界：空 message）
#[test]
fn hedged_nonce_empty_message_returns_valid_nonce() {
    // Arrange
    let priv_key = U256::new(1, 0, 0, 0);
    let message: &[u8] = b"";

    // Act
    let k = generate_hedged_nonce(&priv_key, message).expect("空消息也应生成 nonce");

    // Assert
    assert!(!k.is_zero(), "空消息下 nonce 也必须非零");
}

/// 验证 hedged nonce 可正确序列化为 32 字节（在合法 U256 范围内）
#[test]
fn hedged_nonce_serializes_to_32_bytes() {
    // Arrange
    let priv_key = U256::new(0x9999, 0, 0, 0);
    let message = b"serialization-test";

    // Act
    let k = generate_hedged_nonce(&priv_key, message).expect("nonce 生成成功");
    let bytes = k.to_bytes_be();

    // Assert
    assert_eq!(bytes.len(), 32, "U256 必须序列化为 32 字节");
}

// ===========================================================================
// rng.rs — 跨平台 CSPRNG
// ===========================================================================

/// 验证 fill_random 对空缓冲区返回 Ok（边界：len=0）
#[test]
fn fill_random_empty_buffer_returns_ok() {
    // Arrange
    let mut buf: [u8; 0] = [];

    // Act
    let result = fill_random(&mut buf);

    // Assert
    assert!(result.is_ok(), "空缓冲区应返回 Ok");
}

/// 验证 fill_random 填充 32 字节且返回 Ok
#[test]
fn fill_random_32_bytes_succeeds() {
    // Arrange
    let mut buf = [0u8; 32];

    // Act
    let result = fill_random(&mut buf);

    // Assert — 系统随机源可用时应成功
    assert!(result.is_ok(), "32 字节填充应返回 Ok");
}

/// 验证 random_bytes(0) 返回空 Vec（边界：len=0）
#[test]
fn random_bytes_zero_len_returns_empty_vec() {
    // Act
    let result = random_bytes(0);

    // Assert
    let buf = result.expect("len=0 应返回 Ok");
    assert!(buf.is_empty(), "len=0 应返回空 Vec");
}

/// 验证 random_bytes(32) 返回恰好 32 字节
#[test]
fn random_bytes_32_returns_correct_length() {
    // Act
    let result = random_bytes(32);

    // Assert
    let buf = result.expect("32 字节应返回 Ok");
    assert_eq!(buf.len(), 32, "应返回恰好 32 字节");
}

/// 验证两次 random_bytes 调用产生不同的随机数据（CSPRNG 属性）
#[test]
fn random_bytes_two_calls_produce_different_output() {
    // Act
    let buf1 = random_bytes(32).expect("第一次调用成功");
    let buf2 = random_bytes(32).expect("第二次调用成功");

    // Assert — 全零缓冲碰撞概率极低
    assert_ne!(buf1, buf2, "两次 CSPRNG 调用应产生不同输出");
}

// ===========================================================================
// safegcd.rs — Bernstein-Yang 常量时间模逆
// ===========================================================================

/// KAT：inv(1, p) = 1（单位元的逆元是其自身，适用于任意奇素数 p）
#[test]
fn safegcd_modinv_one_is_one_for_sm2_prime() {
    // Arrange — SM2 曲线素数 p
    let p = Sm2Curve::params().p;
    let one = U256::ONE;

    // Act
    let inv = safegcd_modinv(&one, &p);

    // Assert
    assert_eq!(inv, Some(one), "inv(1) 必须为 1（单位元自逆）");
}

/// KAT：inv(p-1, p) = p-1（因为 (p-1)² ≡ 1 mod p，p 为素数时 p-1 自逆）
#[test]
fn safegcd_modinv_p_minus_one_is_self_inverse() {
    // Arrange
    let p = Sm2Curve::params().p;
    let p_minus_1 = p.sub_mod256(&U256::ONE);

    // Act
    let inv = safegcd_modinv(&p_minus_1, &p);

    // Assert
    assert_eq!(
        inv,
        Some(p_minus_1),
        "inv(p-1) 必须为 p-1（(p-1)²≡1 mod p）"
    );
}

/// 验证 inv(inv(a)) == a（模逆的对合性质，roundtrip）
#[test]
fn safegcd_modinv_double_inverse_returns_original() {
    // Arrange
    let p = Sm2Curve::params().p;
    let a = U256::new(0x123456789ABCDEF0, 0, 0, 0);

    // Act
    let inv_a = safegcd_modinv(&a, &p).expect("a 与素数 p 互素，应有逆元");
    let inv_inv_a = safegcd_modinv(&inv_a, &p).expect("逆元的逆元应存在");

    // Assert
    assert_eq!(
        inv_inv_a, a,
        "inv(inv(a)) 必须等于 a（模逆对合性）"
    );
}

/// 验证 a=0 时返回 None（零元无模逆）
#[test]
fn safegcd_modinv_zero_returns_none() {
    // Arrange
    let p = Sm2Curve::params().p;
    let zero = U256::ZERO;

    // Act
    let inv = safegcd_modinv(&zero, &p);

    // Assert
    assert_eq!(inv, None, "inv(0) 必须返回 None（零元无逆元）");
}

/// 验证偶数模数 p 时返回 None（safegcd 要求奇数模）
#[test]
fn safegcd_modinv_even_modulus_returns_none() {
    // Arrange — p=2 为偶数
    let even_p = U256::new(2, 0, 0, 0);
    let a = U256::ONE;

    // Act
    let inv = safegcd_modinv(&a, &even_p);

    // Assert
    assert_eq!(inv, None, "偶数模数应返回 None（Odd::new 失败）");
}

/// 验证 inv(2) 存在且 inv(inv(2))==2（小整数 KAT）
#[test]
fn safegcd_modinv_two_has_valid_inverse() {
    // Arrange
    let p = Sm2Curve::params().p;
    let two = U256::new(2, 0, 0, 0);

    // Act
    let inv_two = safegcd_modinv(&two, &p).expect("2 与奇素数 p 互素，应有逆元");
    let recovered = safegcd_modinv(&inv_two, &p).expect("逆元的逆元应存在");

    // Assert
    assert_eq!(recovered, two, "inv(inv(2)) 必须等于 2");
}

// ===========================================================================
// ec.rs — 椭圆曲线纯函数（不依赖完整点构造的公共 API）
// ===========================================================================

/// 验证 Sm2Curve::params() 不 panic 且返回 SM2 标准参数
#[test]
fn sm2_curve_params_loads_without_panic() {
    // Act
    let curve = Sm2Curve::params();

    // Assert — p 必须为奇素数（最低位为 1）
    assert!(curve.p.is_odd(), "SM2 p 必须为奇数");
    // n 必须非零
    assert!(!curve.n.is_zero(), "SM2 n 必须非零");
}

/// 验证无穷远点 is_infinity 返回 true
#[test]
fn ec_point_infinity_flag_is_true() {
    // Arrange
    let p = Sm2Curve::params().p;

    // Act
    let inf = EcPoint::infinity(p);

    // Assert
    assert!(inf.is_infinity(), "infinity() 构造的点 is_infinity 必须为 true");
}

/// 验证无穷远点 is_on_curve 返回 true（短路径：无穷远点不经 Fp 运算直接判 true）
#[test]
fn ec_infinity_point_is_on_curve() {
    // Arrange
    let curve = Sm2Curve::params();
    let inf = EcPoint::infinity(curve.p);

    // Act / Assert
    assert!(
        curve.is_on_curve(&inf),
        "无穷远点应视为在曲线上"
    );
}

/// 验证生成元的未压缩编码格式为 0x04 || x || y（65 字节）
#[test]
fn ec_generator_uncompressed_bytes_format_correct() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();

    // Act
    let bytes = g.to_uncompressed_bytes();

    // Assert
    assert_eq!(bytes.len(), 65, "未压缩编码必须为 65 字节");
    assert_eq!(bytes[0], 0x04, "未压缩编码首字节必须为 0x04");
}

/// 验证 EcPoint::select 在 mask=全1 时返回 a，mask=0 时返回 b
#[test]
fn ec_point_select_branchless_picks_correctly() {
    // Arrange
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let inf = EcPoint::infinity(curve.p);

    // Act / Assert — mask 全 1 选 a
    let pick_a = EcPoint::select(&g, &inf, u64::MAX);
    assert_eq!(pick_a, g, "mask=全1 应返回 a (generator)");

    // Act / Assert — mask 全 0 选 b
    let pick_b = EcPoint::select(&g, &inf, 0);
    assert_eq!(pick_b, inf, "mask=0 应返回 b (infinity)");

    // 反向参数：a=infinity, b=generator
    let pick_b_rev = EcPoint::select(&inf, &g, u64::MAX);
    assert_eq!(pick_b_rev, inf, "mask=全1 应返回 a (infinity)");
}

// ===========================================================================
// proptest 不变量（步骤 C，≥3 个）
// ===========================================================================

proptest! {
    /// 不变量 C1：constant_time_eq 满足自反性 — 任意字节串与自身相等
    #[test]
    fn constant_time_eq_reflexive_for_arbitrary_bytes(
        data in prop::collection::vec(0u8..=255, 0..128)
    ) {
        prop_assert!(
            constant_time_eq(&data, &data),
            "自反性：任意字节串与自身比较必须为 true"
        );
    }

    /// 不变量 C2：kdf 输出长度恒等于请求长度（rounds 计算正确，任意合法 out_len）
    #[test]
    fn kdf_output_length_equals_requested(
        km in prop::collection::vec(0u8..=255, 0..64),
        out_len in 0usize..512
    ) {
        let out = kdf(&km, out_len);
        prop_assert_eq!(
            out.len(),
            out_len,
            "kdf 输出长度必须精确等于请求长度"
        );
    }

    /// 不变量 C3：U256::from_bytes_be / to_bytes_be 满足 roundtrip（任意 ≤32 字节输入）
    #[test]
    fn u256_bytes_be_roundtrip_preserves_value(
        bytes in prop::collection::vec(0u8..=255, 0..32)
    ) {
        let n = U256::from_bytes_be(&bytes).expect("≤32 字节应解析成功");
        let recovered = n.to_bytes_be();
        // to_bytes_be 固定返回 32 字节（高位补零），比较时应忽略前导零
        let mut padded = vec![0u8; 32 - bytes.len()];
        padded.extend_from_slice(&bytes);
        prop_assert_eq!(
            &recovered[..],
            &padded[..],
            "from_bytes_be/to_bytes_be roundtrip 必须保持值不变"
        );
    }

    /// 不变量 C4：safegcd 模逆对合性 — inv(inv(a)) == a（SM2 素数下，小整数）
    #[test]
    fn safegcd_modinv_involutive_for_small_values(
        a_low in 1u64..10000
    ) {
        let p = Sm2Curve::params().p;
        let a = U256::new(a_low, 0, 0, 0);
        let inv = safegcd_modinv(&a, &p).expect("小整数与 SM2 素数互素，应有逆元");
        let inv_inv = safegcd_modinv(&inv, &p).expect("逆元的逆元应存在");
        prop_assert_eq!(
            inv_inv, a,
            "inv(inv(a)) 必须等于 a（模逆对合性）"
        );
    }
}
