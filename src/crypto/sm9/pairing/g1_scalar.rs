//! G1 标量乘法与固定基预计算
//!
//! 包含 SM9 G1 生成元缓存、固定基窗口表预计算、公开/秘密标量乘。
//! 拆分自 pairing/mod.rs（Plan 21 Phase 1，铁律 2：核心逻辑 ≤400 行）。

use std::sync::OnceLock;

use crate::crypto::big_int::U256;
use crate::crypto::ec::{EcPoint, Sm9Curve, ec_add_affine};
use crate::crypto::field::Fp;

use super::jacobian::G1Jacobian;
use super::pairing_helpers::ec_double;

static SM9_G1_GENERATOR: OnceLock<EcPoint> = OnceLock::new();

/// SM9 G1 标准生成元 P1。
///
/// 为什么缓存：P1 是标准固定点，很多路径都手写 `EcPoint::new(Fp::new(gx), Fp::new(gy))`。
/// 这虽不是大瓶颈，但统一成一个 OnceLock helper 可以避免重复构造、减少复制粘贴错误，
/// 也让读代码的人知道这里用的是系统生成元而不是业务临时点。
pub(crate) fn g1_generator(curve: &Sm9Curve) -> EcPoint {
    *SM9_G1_GENERATOR
        .get_or_init(|| EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p)))
}

const G1_FIXED_WINDOW_BITS: usize = 4;
const G1_FIXED_WINDOWS: usize = 256 / G1_FIXED_WINDOW_BITS;
const G1_FIXED_TABLE_SIZE: usize = 1 << G1_FIXED_WINDOW_BITS;
static SM9_P1_FIXED_BASE_TABLE: OnceLock<Vec<[EcPoint; G1_FIXED_TABLE_SIZE]>> = OnceLock::new();

fn p1_fixed_base_table(curve: &Sm9Curve) -> &'static Vec<[EcPoint; G1_FIXED_TABLE_SIZE]> {
    SM9_P1_FIXED_BASE_TABLE.get_or_init(|| {
        let mut windows = Vec::with_capacity(G1_FIXED_WINDOWS);
        let mut base = g1_generator(curve);

        for _ in 0..G1_FIXED_WINDOWS {
            let mut table = [EcPoint::infinity(curve.p); G1_FIXED_TABLE_SIZE];
            table[1] = base;
            for digit in 2..G1_FIXED_TABLE_SIZE {
                table[digit] = ec_add(&table[digit - 1], &base, curve);
            }
            windows.push(table);

            for _ in 0..G1_FIXED_WINDOW_BITS {
                base = ec_double(&base, curve);
            }
        }

        windows
    })
}

/// 固定基 P1 的 G1 标量乘（仅用于公开标量）。
///
/// 当前用于验签里的 `[h]P1`，其中 `h` 是签名中公开的挑战值。不要把本函数用于
/// 用户私钥派生里的秘密标量 `t2`：窗口表查询不是常量时间，秘密标量仍走
/// [`scalar_mul_ec`]。
pub(crate) fn scalar_mul_p1_public(k: &U256, curve: &Sm9Curve) -> EcPoint {
    let table = p1_fixed_base_table(curve);
    let mut result = G1Jacobian::identity(curve.p);

    for (window_idx, window_table) in table.iter().enumerate() {
        let bit = window_idx * G1_FIXED_WINDOW_BITS;
        let word_idx = bit / 64;
        let bit_idx = bit % 64;
        let digit = ((k.words[word_idx] >> bit_idx) & 0xF) as usize;
        if digit != 0 {
            result = result.add_affine(&window_table[digit]);
        }
    }

    result.to_affine()
}

fn ct_eq_mask_usize(a: usize, b: usize) -> u64 {
    let x = (a ^ b) as u64;
    let is_nonzero = (x | x.wrapping_neg()) >> 63;
    0u64.wrapping_sub(is_nonzero ^ 1)
}

fn select_g1_window_point(
    window_table: &[EcPoint; G1_FIXED_TABLE_SIZE],
    digit: usize,
    p: U256,
) -> EcPoint {
    let mut selected = EcPoint::infinity(p);
    for (idx, candidate) in window_table.iter().enumerate() {
        let mask = ct_eq_mask_usize(idx, digit);
        selected = EcPoint::select(candidate, &selected, mask);
    }
    selected
}

/// 固定基 P1 的 secret 标量乘加速路径。
///
/// 用于 wrap 里的 `[r]P1`：r 是秘密随机数，不能像公开标量 `[h]P1` 那样
/// `table[digit]` 直接索引。这里对每个窗口扫描完整 16 项，用 mask-select 选点，
/// 避免通过表下标泄露 digit。
pub(crate) fn scalar_mul_p1_secret_window(k: &U256, curve: &Sm9Curve) -> EcPoint {
    let table = p1_fixed_base_table(curve);
    let mut result = G1Jacobian::identity(curve.p);

    for (window_idx, window_table) in table.iter().enumerate() {
        let bit = window_idx * G1_FIXED_WINDOW_BITS;
        let word_idx = bit / 64;
        let bit_idx = bit % 64;
        let digit = ((k.words[word_idx] >> bit_idx) & 0xF) as usize;
        if digit != 0 {
            let selected = select_g1_window_point(window_table, digit, curve.p);
            result = result.add_affine(&selected);
        }
    }

    result.to_affine()
}

/// 椭圆曲线标量乘法（double-and-add）
pub fn scalar_mul_ec(k: &U256, p: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    let mut result = EcPoint::infinity(curve.p);
    let mut base = *p;
    let mut exp = *k;

    while !exp.is_zero() {
        if exp.is_odd() {
            result = ec_add(&result, &base, curve);
        }
        base = ec_double(&base, curve);
        exp = exp.shr1();
    }
    result
}

/// SM9 标量乘法（使用默认曲线参数，供外部 CPU 回退使用）
pub fn scalar_mul_ec_public(k: &U256, p: &EcPoint) -> EcPoint {
    scalar_mul_ec(k, p, &Sm9Curve::params())
}

/// 点加法（EC1: 委托给 ec::ec_add_affine 公共实现）
pub fn ec_add(p1: &EcPoint, p2: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    ec_add_affine(p1, p2, |p| ec_double(p, curve))
}
