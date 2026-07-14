//! crypto 大整数与常量时间集成测试（u512 / constant_time / rng / montgomery）
//! 目标：big_int/u512.rs (0%) / constant_time.rs (33%) / rng.rs (45%) /
//!       field/montgomery/mod.rs (0%) — mul_mod_fast / sqr_mod_fast
//!
//! 注意：rng.rs 的 Err 分支（Windows BCryptGenRandom 与 /dev/urandom 均失败）
//! 在正常运行环境不可达，无法覆盖——见最终报告说明。

use pks_db::crypto::big_int::{U256, U512};
use pks_db::crypto::constant_time::{constant_time_eq, crypto_retry_backoff};
use pks_db::crypto::field::montgomery::{mul_mod_fast, sqr_mod_fast};
use pks_db::crypto::rng::{fill_random, random_bytes};

fn u256(n: u64) -> U256 {
    U256::from_bytes_be(&n.to_be_bytes()).unwrap()
}

fn u512_low(n: u64) -> U512 {
    U512::from_bytes_be(&n.to_be_bytes()).unwrap()
}

// ---------------- u512.rs ----------------

#[test]
fn u512_constants() {
    assert!(U512::ZERO.is_zero());
    assert!(!U512::ONE.is_zero());
}

#[test]
fn u512_from_u256_roundtrip() {
    let hi = u256(0xAA);
    let lo = u256(0xBB);
    let v = U512::from_u256(hi, lo);
    // 高 256 位 = hi，低 256 位 = lo
    let bytes = v.to_bytes_be();
    // lo 在低 32 字节末尾
    assert_eq!(bytes[63], 0xBB);
    // hi 在高 32 字节末尾（bytes[31]）
    assert_eq!(bytes[31], 0xAA);
}

#[test]
fn u512_add_with_carry() {
    // words[0] = u64::MAX + 1 → 进位到 words[1]
    let mut a = U512::ZERO;
    a.words[0] = u64::MAX;
    let mut b = U512::ZERO;
    b.words[0] = 1;
    let r = a.add(&b);
    assert_eq!(r.words[0], 0);
    assert_eq!(r.words[1], 1);
    assert!(r.words[2..].iter().all(|&w| w == 0));
}

#[test]
fn u512_sub_with_borrow() {
    // a = 2^64 (words[1]=1), b = 1 (words[0]=1)：a-b 触发借位
    let mut a = U512::ZERO;
    a.words[1] = 1;
    let mut b = U512::ZERO;
    b.words[0] = 1;
    let r = a.sub(&b);
    // 结果应为 2^64 - 1 = u64::MAX 在 words[0]
    assert_eq!(r.words[0], u64::MAX);
    assert_eq!(r.words[1], 0);
}

#[test]
fn u512_sub_equal_gives_zero() {
    let a = u512_low(123);
    let r = a.sub(&a);
    assert!(r.is_zero());
}

#[test]
fn u512_from_bytes_be_too_long_err() {
    let too_long = vec![0u8; 65];
    assert!(U512::from_bytes_be(&too_long).is_err());
}

#[test]
fn u512_from_bytes_be_short_and_exact() {
    // 短输入（左填充 0）
    let v = U512::from_bytes_be(&[0x01, 0x02]).unwrap();
    assert_eq!(v.to_bytes_be()[63], 0x02);
    assert_eq!(v.to_bytes_be()[62], 0x01);
    // 正好 64 字节往返
    let bytes: Vec<u8> = (0..64u8).collect();
    let v64 = U512::from_bytes_be(&bytes).unwrap();
    assert_eq!(v64.to_bytes_be()[..], bytes[..]);
}

#[test]
fn u512_bit_boundary_and_set() {
    let mut v = U512::ZERO;
    v.words[0] = 0b1010;
    assert!(v.bit(1)); // 2^1 位
    assert!(!v.bit(0));
    assert!(v.bit(3));
    // 越界 → false
    assert!(!v.bit(512));
    assert!(!v.bit(600));
}

#[test]
fn u512_bit_len() {
    assert_eq!(U512::ZERO.bit_len(), 0);
    let mut v = U512::ZERO;
    v.words[0] = 1;
    assert_eq!(v.bit_len(), 1);
    v.words[0] = 0;
    v.words[1] = 1; // 2^64
    assert_eq!(v.bit_len(), 65);
}

#[test]
fn u512_mul_wide_power_of_256() {
    // 2^256 * 2^256 = 2^512 → hi.words[0]=1, lo=0
    let mut a = U512::ZERO;
    a.words[4] = 1; // 2^256
    let (hi, lo) = a.mul_wide(&a);
    assert!(lo.is_zero());
    assert_eq!(hi.words[0], 1);
    assert!(hi.words[1..].iter().all(|&w| w == 0));
}

#[test]
fn u512_mul_wide_small() {
    let a = u512_low(6);
    let b = u512_low(7);
    let (hi, lo) = a.mul_wide(&b);
    assert!(hi.is_zero());
    assert_eq!(lo.words[0], 42);
}

#[test]
fn u512_compare() {
    use std::cmp::Ordering;
    let a = u512_low(5);
    let b = u512_low(5);
    let c = u512_low(10);
    assert_eq!(a.compare(&b), Ordering::Equal);
    assert_eq!(a.compare(&c), Ordering::Less);
    assert_eq!(c.compare(&a), Ordering::Greater);
}

#[test]
fn u512_debug_format() {
    let v = u512_low(255);
    let s = format!("{:?}", v);
    assert!(s.starts_with("U512("));
    assert!(s.contains("ff"));
}

// ---------------- constant_time.rs ----------------

#[test]
fn constant_time_eq_equal_and_diff() {
    assert!(constant_time_eq(b"abc", b"abc"));
    assert!(!constant_time_eq(b"abc", b"abd")); // 内容不同
    assert!(!constant_time_eq(b"abc", b"ab")); // 长度不同
    assert!(constant_time_eq(b"", b"")); // 均空
}

#[test]
fn constant_time_eq_large_buffers() {
    let a = vec![0x42u8; 100];
    let b = vec![0x42u8; 100];
    assert!(constant_time_eq(&a, &b));
    let mut c = b.clone();
    c[99] = 0x00;
    assert!(!constant_time_eq(&a, &c));
}

#[test]
fn crypto_retry_backoff_does_not_panic() {
    // retry=0 → micros=0，不 sleep
    crypto_retry_backoff(0);
    // 大 retry → 上限 1000 微秒
    crypto_retry_backoff(10);
    crypto_retry_backoff(40);
}

// ---------------- rng.rs ----------------

#[test]
fn random_bytes_basic() {
    let v = random_bytes(32).unwrap();
    assert_eq!(v.len(), 32);
    // 极不可能全零（BCryptGenRandom）
    assert!(v.iter().any(|&b| b != 0));
}

#[test]
fn fill_random_into_buffer() {
    let mut buf = [0u8; 16];
    fill_random(&mut buf).unwrap();
    assert!(buf.iter().any(|&b| b != 0));
}

#[test]
fn random_bytes_zero_len() {
    let v = random_bytes(0).unwrap();
    assert!(v.is_empty());
}

#[test]
fn random_bytes_deterministic_len_and_distinct() {
    let a = random_bytes(64).unwrap();
    let b = random_bytes(64).unwrap();
    assert_eq!(a.len(), 64);
    // 两次调用结果应不同（概率意义上）
    assert_ne!(a, b);
}

// ---------------- field/montgomery/mod.rs ----------------

#[test]
fn montgomery_mul_mod_fast_zero_property() {
    let p = u256(7);
    // 0 * b ≡ 0, a * 0 ≡ 0
    let r1 = mul_mod_fast(&u256(0), &u256(5), &p);
    assert!(r1.is_zero());
    let r2 = mul_mod_fast(&u256(5), &u256(0), &p);
    assert!(r2.is_zero());
}

#[test]
fn montgomery_sqr_equals_mul_self() {
    let p = u256(97);
    let a = u256(13);
    let sqr = sqr_mod_fast(&a, &p);
    let mul = mul_mod_fast(&a, &a, &p);
    // sqr_mod_fast 定义为 mul_mod_fast(a, a, p)
    assert_eq!(sqr.to_bytes_be(), mul.to_bytes_be());
}

#[test]
fn montgomery_mul_mod_fast_deterministic_and_bounded() {
    let p = u256(7);
    let a = u256(3);
    let b = u256(4);
    let r1 = mul_mod_fast(&a, &b, &p);
    let r2 = mul_mod_fast(&a, &b, &p);
    assert_eq!(r1.to_bytes_be(), r2.to_bytes_be());
    // 结果应 < p（3*4=12, 12 mod 7 = 5 < 7）：检查结果低位 < 7
    let lo = {
        let be = r1.to_bytes_be();
        let mut last8 = [0u8; 8];
        last8.copy_from_slice(&be[24..32]);
        u64::from_be_bytes(last8)
    };
    // 结果高位必须全零（结果 < 2^64）
    assert!(r1.to_bytes_be()[..24].iter().all(|&x| x == 0));
    assert!(lo < 7, "结果 {} 应 < 7", lo);
}
