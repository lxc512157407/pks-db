//! 密码学模块边界值与异常值深度加固测试
//!
//! 遵循铁律 29 阶段 2 要求：
//! - 覆盖所有边界条件
//! - 覆盖所有错误路径
//! - 精确断言错误类型和消息
//! - 使用 rstest 参数化
//! - 使用 pretty_assertions 增强断言输出

use pks_db::crypto::big_int::U256;
use pks_db::crypto::field::fp::{Fp, Fp2};
use pks_db::crypto::sm3::Sm3Hash;
use pks_db::crypto::sm4::gcm::{sm4_gcm_decrypt, sm4_gcm_encrypt};
use pks_db::error::PksError;
use pretty_assertions::assert_eq;
use rstest::rstest;

// ============================================================================
// U256 大整数运算边界值测试
// ============================================================================

const U256_ONE: U256 = U256::new(1, 0, 0, 0);
const U256_MAX: U256 = U256::new(
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFFFFFFFFFF,
);
// SM2 素数 p = FFFFFFFE FFFFFFFF FFFFFFFF FFFFFFFF FFFFFFFF 00000000 FFFFFFFF FFFFFFFF
const SM2_P: U256 = U256::new(
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFF00000000,
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFEFFFFFFFF,
);

/// 测试零值加法恒等性
#[test]
fn u256_add_zero_identity() {
    // Arrange
    let zero = U256::ZERO;
    let one = U256_ONE;

    // Act
    let result = zero.add_mod256(&one);

    // Assert
    assert_eq!(result, one);
}

/// 测试零值减法恒等性
#[test]
fn u256_sub_zero_identity() {
    // Arrange
    let zero = U256::ZERO;
    let one = U256_ONE;

    // Act
    let result = one.sub_mod256(&zero);

    // Assert
    assert_eq!(result, one);
}

/// 测试最大值加法溢出（mod 2^256）
#[test]
fn u256_add_max_overflow() {
    // Arrange
    let max = U256_MAX;
    let one = U256_ONE;

    // Act
    let result = max.add_mod256(&one);

    // Assert: MAX + 1 = 0 mod 2^256
    assert_eq!(result, U256::ZERO);
}

/// 测试 MAX - 1 + 1 = MAX
#[test]
fn u256_add_max_minus_one_plus_one() {
    // Arrange
    let max_minus_1 = U256::new(
        0xFFFFFFFFFFFFFFFE,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFFFFFFFFFF,
    );
    let one = U256_ONE;

    // Act
    let result = max_minus_1.add_mod256(&one);

    // Assert
    assert_eq!(result, U256_MAX);
}

/// 测试模 p 加法边界：(p-1) + 1 = p mod p = 0
#[test]
fn u256_add_mod_p_minus_1_plus_1() {
    // Arrange
    let p_minus_1 = SM2_P.sub_mod256(&U256_ONE);
    let one = U256_ONE;

    // Act
    let result = p_minus_1.add_mod(&one, &SM2_P);

    // Assert
    assert_eq!(result, U256::ZERO);
}

/// 测试模 p 加法交换律
#[test]
fn u256_add_mod_commutative() {
    // Arrange
    let a = U256::new(12345, 0, 0, 0);
    let b = U256::new(67890, 0, 0, 0);

    // Act
    let result1 = a.add_mod(&b, &SM2_P);
    let result2 = b.add_mod(&a, &SM2_P);

    // Assert
    assert_eq!(result1, result2);
}

/// 测试模 p 减法借位边界
#[test]
fn u256_sub_mod_borrow_boundary() {
    // Arrange
    let a = U256::ZERO;
    let b = U256_ONE;

    // Act
    let result = a.sub_mod(&b, &SM2_P);

    // Assert: 0 - 1 = p - 1 mod p
    assert_eq!(result, SM2_P.sub_mod256(&U256_ONE));
}

/// 测试模 p 乘法单位元
#[test]
fn u256_mul_mod_identity() {
    // Arrange
    let x = U256::new(12345, 67890, 0, 0);
    // 确保 x < p
    let x_mod_p = if x.lt(&SM2_P) {
        x
    } else {
        U256::new(12345, 0, 0, 0)
    };

    // Act
    let result = x_mod_p.mul_mod(&U256_ONE, &SM2_P);

    // Assert: x * 1 = x mod p
    assert_eq!(result, x_mod_p);
}

/// 测试模 p 乘法吸收性
#[test]
fn u256_mul_mod_zero_absorption() {
    // Arrange
    let any = U256::new(12345, 67890, 0, 0);

    // Act
    let result = any.mul_mod(&U256::ZERO, &SM2_P);

    // Assert: x * 0 = 0 mod p
    assert_eq!(result, U256::ZERO);
}

/// 测试零值模逆
#[test]
fn u256_inv_mod_zero() {
    // Arrange
    let zero = U256::ZERO;

    // Act: 0^(-1) mod p = 0^(p-2) mod p
    let result = zero.inv_mod(&SM2_P);

    // Assert: 0 的幂仍为 0
    assert_eq!(result, U256::ZERO);
}

/// 测试 1 的模逆
#[test]
fn u256_inv_mod_one() {
    // Arrange
    let one = U256_ONE;

    // Act
    let result = one.inv_mod(&SM2_P);

    // Assert: 1^(-1) = 1 mod p
    assert_eq!(result, U256_ONE);
}

/// 测试右移 1 位边界值
#[test]
fn u256_shr_one_boundary() {
    // Arrange
    let one = U256_ONE;
    let max = U256_MAX;

    // Act
    let shr_one = one.shr1();

    // Assert
    assert_eq!(shr_one, U256::ZERO);
    assert_eq!(max.shr1().words[3], 0x7FFFFFFFFFFFFFFF);
}

/// 测试跨 word 右移边界
#[test]
fn u256_shr_cross_word_boundary() {
    // Arrange: value with bit 64 set
    let val = U256::new(0, 1, 0, 0);

    // Act
    let result = val.shr1();

    // Assert: bit 64 -> bit 63
    assert_eq!(result.words[0], 1u64 << 63);
    assert_eq!(result.words[1], 0);
}

/// 字节序列化边界：空字节
#[test]
fn u256_from_bytes_empty() {
    // Arrange
    let empty_bytes = &[];

    // Act
    let result = U256::from_bytes_be(empty_bytes);

    // Assert
    assert!(result.is_ok());
    assert_eq!(result.unwrap(), U256::ZERO);
}

/// 字节序列化边界：31 字节
#[test]
fn u256_from_bytes_31_bytes() {
    // Arrange
    let bytes_31 = &[0xAA; 31];

    // Act
    let result = U256::from_bytes_be(bytes_31);

    // Assert
    assert!(result.is_ok());
    let u = result.unwrap();
    let roundtrip = u.to_bytes_be();
    assert_eq!(&roundtrip[1..], bytes_31);
    assert_eq!(roundtrip[0], 0);
}

/// 字节序列化边界：32 字节（正常）
#[test]
fn u256_from_bytes_32_bytes() {
    // Arrange
    let bytes_32 = &[0xAA; 32];

    // Act
    let result = U256::from_bytes_be(bytes_32);

    // Assert
    assert!(result.is_ok());
    let u = result.unwrap();
    let roundtrip = u.to_bytes_be();
    assert_eq!(&roundtrip, bytes_32);
}

/// 字节序列化边界：33 字节（太长 - 错误路径）
#[test]
fn u256_from_bytes_33_bytes_error() {
    // Arrange
    let bytes_33 = &[0xAA; 33];

    // Act
    let result = U256::from_bytes_be(bytes_33);

    // Assert
    assert!(matches!(result, Err(PksError::ValidationError(_))));
    if let Err(PksError::ValidationError(msg)) = result {
        assert!(msg.contains("expected <= 32 bytes"));
        assert!(msg.contains("got 33"));
    }
}

/// 测试 is_zero 边界
#[test]
fn u256_is_zero_boundary() {
    // Arrange
    let zero = U256::ZERO;
    let one = U256_ONE;

    // Act & Assert
    assert!(zero.is_zero());
    assert!(!one.is_zero());
}

/// 测试 is_odd 边界
#[test]
fn u256_is_odd_boundary() {
    // Arrange
    let zero = U256::ZERO;
    let one = U256_ONE;
    let even = U256::new(2, 0, 0, 0);

    // Act & Assert
    assert!(!zero.is_odd());
    assert!(one.is_odd());
    assert!(!even.is_odd());
}

/// 测试比较操作边界值
#[test]
fn u256_comparison_boundary() {
    // Arrange
    let zero = U256::ZERO;
    let one = U256_ONE;
    let max = U256_MAX;

    // Act & Assert
    assert!(zero.lt(&one));
    assert!(one.lt(&max));
    assert!(zero.le(&zero));
    assert!(zero.le(&one));
}

/// 测试异或操作边界值
#[test]
fn u256_xor_boundary() {
    // Arrange
    let zero = U256::ZERO;
    let max = U256_MAX;

    // Act
    let xor_zero = max.xor(&zero);
    let xor_self = max.xor(&max);

    // Assert
    assert_eq!(xor_zero, max);
    assert_eq!(xor_self, U256::ZERO);
}

/// 测试与操作边界值
#[test]
fn u256_and_boundary() {
    // Arrange
    let zero = U256::ZERO;
    let max = U256_MAX;

    // Act
    let and_zero = max.and(&zero);
    let and_self = max.and(&max);

    // Assert
    assert_eq!(and_zero, U256::ZERO);
    assert_eq!(and_self, max);
}

/// 测试 add_mod256 单位元属性
#[test]
fn u256_add_mod256_identity() {
    // Arrange
    let a = U256::new(12345, 67890, 0, 0);

    // Act
    let result = a.add_mod256(&U256::ZERO);

    // Assert
    assert_eq!(result, a);
}

/// 测试 sub_mod256 单位元属性
#[test]
fn u256_sub_mod256_identity() {
    // Arrange
    let a = U256::new(12345, 67890, 0, 0);

    // Act
    let result = a.sub_mod256(&U256::ZERO);

    // Assert
    assert_eq!(result, a);
}

// ============================================================================
// Fp 素域运算边界值测试
// ============================================================================

/// Fp 零元加法恒等性
#[test]
fn fp_zero_add_identity() {
    // Arrange
    let zero = Fp::zero(SM2_P);
    let one = Fp::one(SM2_P);

    // Act
    let result = zero.add(&one);

    // Assert
    assert_eq!(result, one);
}

/// Fp 零元乘法吸收性
#[test]
fn fp_zero_mul_absorption() {
    // Arrange
    let zero = Fp::zero(SM2_P);
    let one = Fp::one(SM2_P);

    // Act
    let result = zero.mul(&one);

    // Assert
    assert_eq!(result, zero);
}

/// Fp 幺元乘法恒等性
#[test]
fn fp_one_mul_identity() {
    // Arrange
    let one = Fp::one(SM2_P);
    let rand = Fp::new(U256::new(12345, 0, 0, 0), SM2_P);

    // Act
    let result = one.mul(&rand);

    // Assert
    assert_eq!(result, rand);
}

/// Fp p-1 边界值加法
#[test]
fn fp_p_minus_one_add_one() {
    // Arrange
    let p_minus_1 = Fp::new(SM2_P.sub_mod256(&U256_ONE), SM2_P);
    let one = Fp::one(SM2_P);

    // Act
    let result = p_minus_1.add(&one);

    // Assert: (p-1) + 1 = 0 mod p
    assert!(result.is_zero());
}

/// Fp 取反边界值：零元取反仍为零
#[test]
fn fp_neg_zero() {
    // Arrange
    let zero = Fp::zero(SM2_P);

    // Act
    let result = zero.neg();

    // Assert
    assert!(result.is_zero());
}

/// Fp 逆元边界值：1 的逆元是 1
#[test]
fn fp_inv_one() {
    // Arrange
    let one = Fp::one(SM2_P);

    // Act
    let result = one.inv();

    // Assert
    assert_eq!(result, one);
}

/// Fp 逆元边界值：a * a^(-1) = 1
#[test]
fn fp_inv_product_identity() {
    // Arrange
    let a = Fp::new(U256::new(123456789, 0, 0, 0), SM2_P);

    // Act
    let a_inv = a.inv();
    let product = a.mul(&a_inv);

    // Assert
    assert_eq!(product, Fp::one(SM2_P));
}

/// Fp 加法结合律验证
#[test]
fn fp_add_associative() {
    // Arrange
    let a = Fp::new(U256::new(111, 0, 0, 0), SM2_P);
    let b = Fp::new(U256::new(222, 0, 0, 0), SM2_P);
    let c = Fp::new(U256::new(333, 0, 0, 0), SM2_P);

    // Act
    let left = a.add(&b).add(&c);
    let right = a.add(&b.add(&c));

    // Assert
    assert_eq!(left, right);
}

/// Fp 加法交换律验证
#[test]
fn fp_add_commutative() {
    // Arrange
    let a = Fp::new(U256::new(111, 0, 0, 0), SM2_P);
    let b = Fp::new(U256::new(222, 0, 0, 0), SM2_P);

    // Act
    let left = a.add(&b);
    let right = b.add(&a);

    // Assert
    assert_eq!(left, right);
}

/// Fp 乘法交换律验证
#[test]
fn fp_mul_commutative() {
    // Arrange
    let a = Fp::new(U256::new(111, 0, 0, 0), SM2_P);
    let b = Fp::new(U256::new(222, 0, 0, 0), SM2_P);

    // Act
    let left = a.mul(&b);
    let right = b.mul(&a);

    // Assert
    assert_eq!(left, right);
}

/// Fp 取反对合性：-(-a) = a
#[test]
fn fp_neg_involution() {
    // Arrange
    let a = Fp::new(U256::new(12345, 0, 0, 0), SM2_P);

    // Act
    let result = a.neg().neg();

    // Assert
    assert_eq!(result, a);
}

// ============================================================================
// Fp2 二次扩域边界值测试
// ============================================================================

/// Fp2 零元加法恒等性
#[test]
fn fp2_zero_add_identity() {
    // Arrange
    let zero = Fp2::zero(SM2_P);
    let one = Fp2::one(SM2_P);

    // Act
    let result = zero.add(&one);

    // Assert
    assert_eq!(result, one);
}

/// Fp2 零元乘法吸收性
#[test]
fn fp2_zero_mul_absorption() {
    // Arrange
    let zero = Fp2::zero(SM2_P);
    let one = Fp2::one(SM2_P);

    // Act
    let result = zero.mul(&one);

    // Assert
    assert_eq!(result, zero);
}

/// Fp2 幺元乘法恒等性
#[test]
fn fp2_one_mul_identity() {
    // Arrange
    let one = Fp2::one(SM2_P);
    let a = Fp2::new(
        Fp::new(U256::new(123, 0, 0, 0), SM2_P),
        Fp::new(U256::new(456, 0, 0, 0), SM2_P),
    );

    // Act
    let result = one.mul(&a);

    // Assert
    assert_eq!(result, a);
}

/// Fp2 取反边界值
#[test]
fn fp2_neg_zero() {
    // Arrange
    let zero = Fp2::zero(SM2_P);

    // Act
    let result = zero.neg();

    // Assert
    assert!(result.is_zero());
}

/// Fp2 共轭边界值：实数的共轭等于自身
#[test]
fn fp2_conj_real_element() {
    // Arrange
    let a = Fp2::new(Fp::new(U256::new(123, 0, 0, 0), SM2_P), Fp::zero(SM2_P));

    // Act
    let result = a.conj();

    // Assert
    assert_eq!(result.a, a.a);
    assert!(result.b.is_zero());
}

/// Fp2 逆元恒等性验证
#[test]
fn fp2_inv_product_identity() {
    // Arrange
    let a = Fp2::new(
        Fp::new(U256::new(123, 0, 0, 0), SM2_P),
        Fp::new(U256::new(456, 0, 0, 0), SM2_P),
    );

    // Act
    let a_inv = a.inv();
    let product = a.mul(&a_inv);

    // Assert
    assert_eq!(product, Fp2::one(SM2_P));
}

/// Fp2 零元取共轭仍为零
#[test]
fn fp2_conj_zero() {
    // Arrange
    let zero = Fp2::zero(SM2_P);

    // Act
    let result = zero.conj();

    // Assert
    assert!(result.is_zero());
}

/// Fp2 共轭对合性：conj(conj(a)) = a
#[test]
fn fp2_conj_involution() {
    // Arrange
    let a = Fp2::new(
        Fp::new(U256::new(123, 0, 0, 0), SM2_P),
        Fp::new(U256::new(456, 0, 0, 0), SM2_P),
    );

    // Act
    let result = a.conj().conj();

    // Assert
    assert_eq!(result, a);
}

/// Fp2 取反对合性：-(-a) = a
#[test]
fn fp2_neg_involution() {
    // Arrange
    let a = Fp2::new(
        Fp::new(U256::new(123, 0, 0, 0), SM2_P),
        Fp::new(U256::new(456, 0, 0, 0), SM2_P),
    );

    // Act
    let result = a.neg().neg();

    // Assert
    assert_eq!(result, a);
}

// ============================================================================
// SM3 哈希边界值测试
// ============================================================================

/// SM3 空输入哈希（国家标准向量）
#[test]
fn sm3_hash_empty_input() {
    // Arrange
    let empty = &[];

    // Act
    let hash = Sm3Hash::hash(empty);

    // Assert: SM3("") 标准结果
    let expected = [
        0x1A, 0xB2, 0x1D, 0x83, 0x55, 0xCF, 0xA1, 0x7F, 0x8E, 0x61, 0x19, 0x48, 0x31, 0xE8, 0x1A,
        0x8F, 0x22, 0xBE, 0xC8, 0xC7, 0x28, 0xFE, 0xFB, 0x74, 0x7E, 0xD0, 0x35, 0xEB, 0x50, 0x82,
        0xAA, 0x2B,
    ];
    assert_eq!(hash, expected);
}

/// SM3 输入 63 字节（刚好一块 - 1）
#[test]
fn sm3_hash_63_bytes() {
    // Arrange
    let input = &[0xAA; 63];

    // Act
    let hash1 = Sm3Hash::hash(input);

    // Assert: streaming 与一次性结果一致
    let mut hasher = Sm3Hash::new();
    hasher.update(input);
    let hash2 = hasher.finalize();

    assert_eq!(hash1, hash2);
}

/// SM3 输入 64 字节（刚好一块）
#[test]
fn sm3_hash_64_bytes() {
    // Arrange
    let input = &[0xAA; 64];

    // Act
    let hash1 = Sm3Hash::hash(input);

    // Assert
    let mut hasher = Sm3Hash::new();
    hasher.update(input);
    let hash2 = hasher.finalize();

    assert_eq!(hash1, hash2);
}

/// SM3 输入 65 字节（一块 + 1 字节）
#[test]
fn sm3_hash_65_bytes() {
    // Arrange
    let input = &[0xAA; 65];

    // Act
    let hash1 = Sm3Hash::hash(input);

    // Assert
    let mut hasher = Sm3Hash::new();
    hasher.update(input);
    let hash2 = hasher.finalize();

    assert_eq!(hash1, hash2);
}

/// SM3 全 0 输入
#[test]
fn sm3_hash_all_zeros() {
    // Arrange
    let input = &[0x00; 128];

    // Act
    let hash1 = Sm3Hash::hash(input);

    // Assert
    let mut hasher = Sm3Hash::new();
    hasher.update(input);
    let hash2 = hasher.finalize();

    assert_eq!(hash1, hash2);
}

/// SM3 全 1 输入
#[test]
fn sm3_hash_all_ones() {
    // Arrange
    let input = &[0xFF; 128];

    // Act
    let hash1 = Sm3Hash::hash(input);

    // Assert
    let mut hasher = Sm3Hash::new();
    hasher.update(input);
    let hash2 = hasher.finalize();

    assert_eq!(hash1, hash2);
}

/// SM3 对齐边界：55 字节（55 + pad = 64）
#[test]
fn sm3_hash_55_bytes_pad_64() {
    // Arrange
    let input = &[0xBB; 55];

    // Act
    let hash1 = Sm3Hash::hash(input);

    // Assert
    let mut hasher = Sm3Hash::new();
    hasher.update(input);
    let hash2 = hasher.finalize();

    assert_eq!(hash1, hash2);
}

/// SM3 对齐边界：56 字节（56 + pad = 128）
#[test]
fn sm3_hash_56_bytes_pad_128() {
    // Arrange
    let input = &[0xBB; 56];

    // Act
    let hash1 = Sm3Hash::hash(input);

    // Assert
    let mut hasher = Sm3Hash::new();
    hasher.update(input);
    let hash2 = hasher.finalize();

    assert_eq!(hash1, hash2);
}

/// SM3 流式哈希多段更新
#[test]
fn sm3_streaming_multi_update() {
    // Arrange
    let input1 = &[0xAA; 30];
    let input2 = &[0xBB; 30];
    let input3 = &[0xCC; 30];

    // Act
    let mut hasher = Sm3Hash::new();
    hasher.update(input1);
    hasher.update(input2);
    hasher.update(input3);
    let hash_stream = hasher.finalize();

    // 一次性哈希
    let mut combined = Vec::new();
    combined.extend_from_slice(input1);
    combined.extend_from_slice(input2);
    combined.extend_from_slice(input3);
    let hash_once = Sm3Hash::hash(&combined);

    // Assert
    assert_eq!(hash_stream, hash_once);
}

/// SM3 单字节输入
#[test]
fn sm3_hash_single_byte() {
    // Arrange
    let inputs = [0x00, 0x01, 0x7F, 0x80, 0xFF];

    // Act & Assert
    for &byte in &inputs {
        let hash = Sm3Hash::hash(&[byte]);
        assert_eq!(hash.len(), 32);
    }
}

/// SM3 标准测试向量 "abc"
#[test]
fn sm3_hash_standard_abc() {
    // Arrange
    let input = b"abc";

    // Act
    let hash = Sm3Hash::hash(input);

    // Assert: SM3("abc") 标准结果
    let expected = [
        0x66, 0xC7, 0xF0, 0xF4, 0x62, 0xEE, 0xED, 0xD9, 0xD1, 0xF2, 0xD4, 0x6B, 0xDC, 0x10, 0xE4,
        0xE2, 0x41, 0x67, 0xC4, 0x87, 0x5C, 0xF2, 0xF7, 0xA2, 0x29, 0x7D, 0xA0, 0x2B, 0x8F, 0x4B,
        0xA8, 0xE0,
    ];
    assert_eq!(hash, expected);
}

/// SM3 幂等性：哈希结果不应随调用次数改变
#[test]
fn sm3_hash_idempotent() {
    // Arrange
    let input = b"hello world";

    // Act
    let hash1 = Sm3Hash::hash(input);
    let hash2 = Sm3Hash::hash(input);

    // Assert
    assert_eq!(hash1, hash2);
}

// ============================================================================
// SM4-GCM 边界值测试
// ============================================================================

/// SM4-GCM 密钥长度边界：16 字节（正确）
#[test]
fn sm4_gcm_key_correct_length() {
    // Arrange
    let key = &[0x00; 16];
    let nonce = &[0x00; 12];
    let aad = &[];
    let plaintext = &[0xAA; 16];

    // Act
    let result = sm4_gcm_encrypt(key, nonce, aad, plaintext);

    // Assert
    assert!(result.is_some());
}

/// SM4-GCM nonce 长度边界：11 字节（太短 - 错误路径）
#[test]
fn sm4_gcm_nonce_too_short() {
    // Arrange
    let key = &[0x00; 16];
    let nonce_short = &[0x00; 11]; // 需要 12 字节 nonce
    let aad = &[];
    let plaintext = &[];

    // Act
    let result = sm4_gcm_encrypt(key, nonce_short, aad, plaintext);

    // Assert
    assert!(result.is_none());
}

/// SM4-GCM nonce 长度边界：13 字节（太长 - 错误路径）
#[test]
fn sm4_gcm_nonce_too_long() {
    // Arrange
    let key = &[0x00; 16];
    let nonce_long = &[0x00; 13];
    let aad = &[];
    let plaintext = &[];

    // Act
    let result = sm4_gcm_encrypt(key, nonce_long, aad, plaintext);

    // Assert
    assert!(result.is_none());
}

/// SM4-GCM nonce 长度边界：12 字节（标准）
#[test]
fn sm4_gcm_nonce_correct_length() {
    // Arrange
    let key = &[0x00; 16];
    let nonce = &[0x00; 12];
    let aad = &[];
    let plaintext = &[0xAA; 16];

    // Act
    let result = sm4_gcm_encrypt(key, nonce, aad, plaintext);

    // Assert
    assert!(result.is_some());
}

/// SM4-GCM 空明文加密解密
#[test]
fn sm4_gcm_empty_plaintext() {
    // Arrange
    let key = &[0x01; 16];
    let nonce = &[0x02; 12];
    let aad = &[0x03; 16];
    let plaintext = &[];

    // Act
    let (ciphertext, tag) = sm4_gcm_encrypt(key, nonce, aad, plaintext).unwrap();
    let result = sm4_gcm_decrypt(key, nonce, aad, &ciphertext, &tag);

    // Assert
    assert!(result.is_some());
    assert!(result.unwrap().is_empty());
}

/// SM4-GCM 空密文解密验证
#[test]
fn sm4_gcm_empty_ciphertext() {
    // Arrange
    let key = &[0x01; 16];
    let nonce = &[0x02; 12];
    let aad = &[0x03; 16];

    // Act
    let (ciphertext, tag) = sm4_gcm_encrypt(key, nonce, aad, &[]).unwrap();
    let result = sm4_gcm_decrypt(key, nonce, aad, &ciphertext, &tag);

    // Assert
    assert!(result.is_some());
    assert!(result.unwrap().is_empty());
}

/// SM4-GCM 空 AAD 边界
#[test]
fn sm4_gcm_empty_aad() {
    // Arrange
    let key = &[0x01; 16];
    let nonce = &[0x02; 12];
    let aad = &[];
    let plaintext = &[0xAA; 32];

    // Act
    let (ciphertext, tag) = sm4_gcm_encrypt(key, nonce, aad, plaintext).unwrap();
    let result = sm4_gcm_decrypt(key, nonce, aad, &ciphertext, &tag);

    // Assert
    assert!(result.is_some());
    assert_eq!(result.unwrap(), plaintext);
}

/// SM4-GCM 大 AAD 边界
#[test]
fn sm4_gcm_large_aad() {
    // Arrange
    let key = &[0x01; 16];
    let nonce = &[0x02; 12];
    let aad = &[0x03; 1024]; // 1KB AAD
    let plaintext = &[0xAA; 32];

    // Act
    let (ciphertext, tag) = sm4_gcm_encrypt(key, nonce, aad, plaintext).unwrap();
    let result = sm4_gcm_decrypt(key, nonce, aad, &ciphertext, &tag);

    // Assert
    assert!(result.is_some());
    assert_eq!(result.unwrap(), plaintext);
}

/// SM4-GCM 标签错误验证（错误路径）
#[test]
fn sm4_gcm_wrong_tag_rejection() {
    // Arrange
    let key = &[0x01; 16];
    let nonce = &[0x02; 12];
    let aad = &[];
    let plaintext = &[0xAA; 16];

    // Act
    let (ciphertext, _tag) = sm4_gcm_encrypt(key, nonce, aad, plaintext).unwrap();
    let wrong_tag = &[0xFF; 16];
    let result = sm4_gcm_decrypt(key, nonce, aad, &ciphertext, wrong_tag);

    // Assert
    assert!(result.is_none());
}

/// SM4-GCM 密文被篡改验证（错误路径）
#[test]
fn sm4_gcm_tampered_ciphertext_rejection() {
    // Arrange
    let key = &[0x01; 16];
    let nonce = &[0x02; 12];
    let aad = &[];
    let plaintext = &[0xAA; 16];

    // Act
    let (ciphertext, tag) = sm4_gcm_encrypt(key, nonce, aad, plaintext).unwrap();

    // 篡改密文
    let mut tampered = ciphertext.clone();
    if !tampered.is_empty() {
        tampered[0] ^= 0xFF;
    }

    let result = sm4_gcm_decrypt(key, nonce, aad, &tampered, &tag);

    // Assert
    assert!(result.is_none());
}

/// SM4-GCM AAD 不匹配验证（错误路径）
#[test]
fn sm4_gcm_aad_mismatch_rejection() {
    // Arrange
    let key = &[0x01; 16];
    let nonce = &[0x02; 12];
    let aad_enc = &[0x03; 16];
    let aad_dec = &[0x04; 16]; // 不同的 AAD
    let plaintext = &[0xAA; 16];

    // Act
    let (ciphertext, tag) = sm4_gcm_encrypt(key, nonce, aad_enc, plaintext).unwrap();
    let result = sm4_gcm_decrypt(key, nonce, aad_dec, &ciphertext, &tag);

    // Assert
    assert!(result.is_none());
}

/// SM4-GCM 密钥不匹配验证（错误路径）
#[test]
fn sm4_gcm_key_mismatch_rejection() {
    // Arrange
    let key_enc = &[0x01; 16];
    let key_dec = &[0x02; 16]; // 不同的密钥
    let nonce = &[0x02; 12];
    let aad = &[];
    let plaintext = &[0xAA; 16];

    // Act
    let (ciphertext, tag) = sm4_gcm_encrypt(key_enc, nonce, aad, plaintext).unwrap();
    let result = sm4_gcm_decrypt(key_dec, nonce, aad, &ciphertext, &tag);

    // Assert
    assert!(result.is_none());
}

/// SM4-GCM 1 字节明文加密解密
#[test]
fn sm4_gcm_one_byte_plaintext() {
    // Arrange
    let key = &[0x01; 16];
    let nonce = &[0x02; 12];
    let aad = &[];
    let plaintext = &[0xAA];

    // Act
    let (ciphertext, tag) = sm4_gcm_encrypt(key, nonce, aad, plaintext).unwrap();
    let result = sm4_gcm_decrypt(key, nonce, aad, &ciphertext, &tag);

    // Assert
    assert!(result.is_some());
    assert_eq!(result.unwrap(), plaintext);
}

/// SM4-GCM 15 字节明文（未满一块）
#[test]
fn sm4_gcm_15_byte_plaintext() {
    // Arrange
    let key = &[0x01; 16];
    let nonce = &[0x02; 12];
    let aad = &[];
    let plaintext = &[0xAA; 15];

    // Act
    let (ciphertext, tag) = sm4_gcm_encrypt(key, nonce, aad, plaintext).unwrap();
    let result = sm4_gcm_decrypt(key, nonce, aad, &ciphertext, &tag);

    // Assert
    assert!(result.is_some());
    assert_eq!(result.unwrap(), plaintext);
}

/// SM4-GCM 加密解密往返一致性
#[rstest]
#[case(&[0x00; 16], &[0x00; 16])]
#[case(&[0xFF; 16], &[0xFF; 16])]
#[case(&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10], &[0xAA; 64])]
fn sm4_gcm_roundtrip_consistency(#[case] key: &[u8; 16], #[case] plaintext: &[u8]) {
    // Arrange
    let nonce = &[
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C,
    ];
    let aad = &[0x10, 0x20, 0x30];

    // Act
    let (ciphertext, tag) = sm4_gcm_encrypt(key, nonce, aad, plaintext).unwrap();
    let result = sm4_gcm_decrypt(key, nonce, aad, &ciphertext, &tag);

    // Assert
    assert!(result.is_some());
    assert_eq!(result.unwrap(), plaintext);
}

/// SM4-GCM 密文截断错误（错误路径）
#[test]
fn sm4_gcm_truncated_ciphertext() {
    // Arrange
    let key = &[0x01; 16];
    let nonce = &[0x02; 12];
    let aad = &[];
    let plaintext = &[0xAA; 32];

    // Act
    let (ciphertext, tag) = sm4_gcm_encrypt(key, nonce, aad, plaintext).unwrap();

    // 截断密文
    let truncated = &ciphertext[..ciphertext.len() / 2];
    let result = sm4_gcm_decrypt(key, nonce, aad, truncated, &tag);

    // Assert: 虽然密文被截断，但认证失败，应返回 None
    assert!(result.is_none());
}
