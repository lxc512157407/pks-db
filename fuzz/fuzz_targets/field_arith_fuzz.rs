//! Fuzz target: 有限域 Fp 算术（模数 p = 10^9+7）
//!
//! 对任意派生元素 a, b，验证域公理在纯 Rust 实现下保持：
//! - (a+b)-b == a, (a-b)+b == a
//! - -(-a) == a
//! - a*1 == a
//! - a*a^-1 == 1 (a≠0), (a^-1)^-1 == a
//! - a^2 == a*a
//! - a*(a+b) == a*a + a*b （分配律）
//! inv 对零元会 panic（文档约定调用方保证非零），故对零元跳过。
//!
//! 该 target 覆盖 field 模块的 add/sub/mul/sqr/neg/inv 纯 Rust 路径；
//! 在支持 BMI2/ADX 的 runner 上经运行时分发亦走优化路径（sm2_modmul_fused 等）。
//!
//!   cargo +nightly fuzz run field_arith_fuzz -- -runs=200000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_crypto::crypto::big_int::U256;
use pks_crypto::crypto::field::Fp;

const PM: u64 = 1_000_000_007; // 素数

fn p() -> U256 {
    U256::new(PM, 0, 0, 0)
}

fn mk(v: u64) -> Fp {
    Fp::new(U256::new(v % PM, 0, 0, 0), p())
}

fn take_u64(data: &[u8], off: usize) -> u64 {
    let mut buf = [0u8; 8];
    for (i, b) in data.iter().skip(off).take(8).enumerate() {
        buf[i] = *b;
    }
    u64::from_le_bytes(buf)
}

fuzz_target!(|data: &[u8]| {
    let va = take_u64(data, 0);
    let vb = take_u64(data, 8);
    let a = mk(va);
    let b = mk(vb);
    let one = Fp::one(p());

    // 加/减互逆
    assert_eq!(a.add(&b).sub(&b), a, "Fp (a+b)-b == a");
    assert_eq!(a.sub(&b).add(&b), a, "Fp (a-b)+b == a");

    // 取负互逆
    assert_eq!(a.neg().neg(), a, "Fp -(-a) == a");

    // 乘法单位元
    assert_eq!(a.mul(&one), a, "Fp a*1 == a");

    // 乘法逆元（非零）
    if !a.is_zero() {
        let ainv = a.inv();
        assert_eq!(ainv.inv(), a, "Fp (a^-1)^-1 == a");
        assert_eq!(a.mul(&ainv), one, "Fp a*a^-1 == 1");
    }
    if !b.is_zero() {
        let binv = b.inv();
        assert_eq!(b.mul(&binv), one, "Fp b*b^-1 == 1");
    }

    // 平方 == 自乘
    assert_eq!(a.sqr(), a.mul(&a), "Fp a^2 == a*a");

    // 分配律：a*(a+b) == a*a + a*b
    let c = a.add(&b);
    let lhs = a.mul(&c);
    let rhs = a.mul(&a).add(&a.mul(&b));
    assert_eq!(lhs, rhs, "Fp a*(a+b) == a*a + a*b");
});
