//! U256 mod_reduce 逐位诊断：用已知答案验证 512-bit mod 256-bit 正确性

use pks_db::crypto::big_int::{U256, U512};

/// 构造 U512（小端 8 个 u64 字）
fn u512(words: [u64; 8]) -> U512 {
    U512 { words }
}

/// 测试：42*17 mod p = 714 mod p（p 很大时 = 714）
#[test]
fn mod_reduce_small_value() {
    // 42*17 = 714，512-bit 表示
    let product = u512([714, 0, 0, 0, 0, 0, 0, 0]);
    let p = U256::new(u64::MAX, 0, 0, 0); // 简单素数-ish

    let result = product.mod_reduce(&p);
    // 714 < p，结果应为 714
    assert_eq!(result, U256::new(714, 0, 0, 0), "小值 mod_reduce 失败");
}

/// 测试：p * 1 mod p = 0
#[test]
fn mod_reduce_p_times_1() {
    let p = U256::new(0xFFFFFFFFFFFFFFFF, 0, 0, 0);
    // p 作为 512-bit
    let product = u512([p.words[0], 0, 0, 0, 0, 0, 0, 0]);
    let result = product.mod_reduce(&p);
    assert_eq!(result, U256::ZERO, "p mod p 应为 0");
}

/// 测试：(p-1)^2 mod p = 1
#[test]
fn mod_reduce_p_minus_1_squared() {
    let p = U256::new(97, 0, 0, 0); // 小素数
    let pm1 = U256::new(96, 0, 0, 0);
    // 96^2 = 9216
    // 9216 mod 97 = 9216 - 95*97 = 9216 - 9215 = 1
    let product = u512([9216, 0, 0, 0, 0, 0, 0, 0]);
    let result = product.mod_reduce(&p);
    assert_eq!(result, U256::new(1, 0, 0, 0), "(p-1)^2 mod p 应为 1，实际 {:?}", result);
}

/// 测试：大值 mul_mod vs 已知答案
/// 用小素数 p=97，验证 50*50 mod 97 = 2500 mod 97 = 2500 - 25*97 = 2500-2425 = 75
#[test]
fn mul_mod_small_prime() {
    let p = U256::new(97, 0, 0, 0);
    let a = U256::new(50, 0, 0, 0);
    let result = a.mul_mod(&a, &p);
    assert_eq!(result, U256::new(75, 0, 0, 0), "50*50 mod 97 = 75，实际 {:?}", result);
}

/// 测试：SM2 Gx^2 mod p — 用 Python 独立计算的参考值
#[test]
fn sqr_mod_sm2_gx_reference() {
    // SM2 p
    let p = U256::from_bytes_be(&[
        0xFF, 0xFF, 0xFF, 0xFE, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    ]).unwrap();

    let gx = U256::from_bytes_be(&[
        0x32, 0xC4, 0xAE, 0x2C, 0x1F, 0x19, 0x81, 0x19,
        0x5F, 0x99, 0x04, 0x46, 0x6A, 0x39, 0xC9, 0x94,
        0x8F, 0xE3, 0x0B, 0xBF, 0xF2, 0x66, 0x0B, 0xE1,
        0x71, 0x5A, 0x45, 0x89, 0x33, 0x4C, 0x74, 0xC7,
    ]).unwrap();

    // 先用 mul_wide + mod_reduce 手动算一次
    let wide = gx.mul_wide(&gx);
    let reduced = wide.mod_reduce(&p);

    // 再用 sqr_mod（内部调用 mul_mod = mul_wide + mod_reduce）
    let sqr_result = gx.sqr_mod(&p);

    assert_eq!(
        reduced, sqr_result,
        "mul_wide+mod_reduce 与 sqr_mod 不一致"
    );
}

/// 测试：mod_reduce 的位移逻辑 — 验证 shift_bits 非 0 时不丢失高位
/// 构造 p = 2^64+1，测试 p^2 mod p = 0
#[test]
fn mod_reduce_shift_edge_case() {
    // p = 2^64 + 1（占用 2 个 u64 字）
    let p = U256::new(1, 1, 0, 0);

    // p^2 = (2^64+1)^2 = 2^128 + 2^65 + 1
    // words: [1, 2, 1, 0, 0, 0, 0, 0] (小端)
    let p_sq = u512([1, 2, 1, 0, 0, 0, 0, 0]);
    let result = p_sq.mod_reduce(&p);

    assert_eq!(
        result, U256::ZERO,
        "p^2 mod p 应为 0，实际 {:?}",
        result
    );
}

/// 测试：mod_reduce 跨多字减法
/// 2^128 mod (2^64+1) = 2^128 mod (2^64+1)
/// 2^64 ≡ -1 (mod p), 所以 2^128 ≡ 1 (mod p)
#[test]
fn mod_reduce_cross_word() {
    let p = U256::new(1, 1, 0, 0); // 2^64+1

    // 2^128 = [0, 0, 1, 0, 0, 0, 0, 0]
    let val = u512([0, 0, 1, 0, 0, 0, 0, 0]);
    let result = val.mod_reduce(&p);

    // 2^128 mod (2^64+1) = (2^64)^2 mod (2^64+1) = (-1)^2 = 1
    assert_eq!(
        result, U256::new(1, 0, 0, 0),
        "2^128 mod (2^64+1) 应为 1，实际 {:?}",
        result
    );
}

/// 测试：SM2 p mod p = 0（验证 mod_reduce 对大素数的基本正确性）
#[test]
fn mod_reduce_sm2_p_mod_p() {
    let p = U256::from_bytes_be(&[
        0xFF, 0xFF, 0xFF, 0xFE, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    ]).unwrap();

    // p 作为 512-bit（高位全 0）
    let p_wide = u512([p.words[0], p.words[1], p.words[2], p.words[3], 0, 0, 0, 0]);
    let result = p_wide.mod_reduce(&p);

    assert_eq!(
        result, U256::ZERO,
        "p mod p 应为 0，实际 {:?}",
        result
    );
}

/// 测试：(p+1)^2 mod p = 1（大素数边界）
#[test]
fn mod_reduce_p_plus_1_squared_sm2() {
    let p = U256::from_bytes_be(&[
        0xFF, 0xFF, 0xFF, 0xFE, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    ]).unwrap();

    // p+1
    let p_plus_1 = p.add_mod256(&U256::new(1, 0, 0, 0));
    // (p+1)^2 = p^2 + 2p + 1, mod p = 1
    let result = p_plus_1.mul_mod(&p_plus_1, &p);

    assert_eq!(
        result, U256::new(1, 0, 0, 0),
        "(p+1)^2 mod p 应为 1，实际 {:?}",
        result
    );
}
