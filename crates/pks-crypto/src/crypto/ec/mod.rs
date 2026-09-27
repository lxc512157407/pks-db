//! 椭圆曲线基础运算 — SM2/SM9 共用
//!
//! SM2 曲线：y² = x³ + ax + b (mod p)
//! SM9 曲线：y² = x³ + b (mod p)
//!
//! 实现成熟度: [Full]

use std::sync::LazyLock;

use super::big_int::U256;
use super::ec_helpers::hex_to_bytes;
use super::field::Fp;

mod point;
mod sm2_curve;
mod sm9_curve;

pub use point::*;
pub use sm2_curve::*;
pub use sm9_curve::*;

#[cfg(test)]
mod coverage_tests;
