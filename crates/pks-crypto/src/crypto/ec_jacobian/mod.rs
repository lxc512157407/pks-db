//! SM2 Jacobian 射影坐标运算（plan21 Phase C）。
//!
//! 核心动机：当前 `ec_rcb::scalar_mul_rcb` 走仿射 fallback，256 次循环
//! 每次点加/倍点都调 `Fp::inv()`（safegcd），共 ~256 次模逆。
//! 真正的 Jacobian mixed-add 在循环内 **0 次模逆**，仅末尾 `to_affine` 做 1 次。
//! 预期 SM2 标量乘加速 5-10x。
//!
//! 公式来源：EFD (Explicit-Formulas Database)
//! https://hyperelliptic.org/EFD/g1p/auto-shortw-jacobian-3.html
//!
//! SM2 曲线 y² = x³ - 3x + b，a ≡ -3 (mod p)，倍点用 a=-3 特化公式。

// 密码学核心模块：循环边界恒定（0..4 等），文件级豁免
#![allow(clippy::indexing_slicing)]
use std::sync::LazyLock;

use super::big_int::U256;
use super::ec::{EcPoint, Sm2Curve};
use super::ec_ct::{ct_select_jacobian, ct_select_table_to_jacobian, z_is_zero_mask};
use super::field::Fp;

mod point_ops;
mod scalar_mul;

pub use point_ops::*;
pub use scalar_mul::*;

#[cfg(test)]
mod coverage_tests;
