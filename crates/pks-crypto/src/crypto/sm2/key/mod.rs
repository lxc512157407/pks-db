//! SM2 密钥域（key.rs 目录化 1:1 下沉）。

//! SM2 密钥对及用户标识杂凑值计算
//!
//! 包含密钥对生成、导入导出、ZA 杂凑值计算等功能。
//!
//! S2.15: 使用 `zeroize::ZeroizeOnDrop` 自动在离开作用域时擦除私钥，
//! 替代手写的 `Drop` + `write_volatile`，保证不遗漏字段并避免被优化掉。
//!
//! 实现成熟度: [Full]

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use super::super::big_int::U256;
use super::super::ec::{EcPoint, Sm2Curve};
use super::super::field::Fp;
use super::super::rng;
use super::super::sm3::Sm3Hash;
use super::sign::Sm2Signature;
use crate::error::{PksError, PksResult};
use std::sync::OnceLock;
use zeroize::ZeroizeOnDrop;

mod keypair;
mod za;

pub use keypair::*;
pub use za::*;
pub use za::compute_za;

#[cfg(test)]
mod coverage_tests;
