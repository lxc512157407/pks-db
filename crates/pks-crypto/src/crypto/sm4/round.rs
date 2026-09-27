//! 轮函数与变换（自 sm4/mod.rs 1:1 下沉）：rotl/tau/linear/T 变换族。

use crate::error::{PksError, PksResult};
use std::sync::atomic::{AtomicU64, Ordering};
use zeroize::{Zeroize, ZeroizeOnDrop};

pub(crate) fn rotl32(x: u32, n: u32) -> u32 {
    x.rotate_left(n)
}

/// 非线性变换 τ — 根据 feature flag 自动选择最优实现
///
/// 启用 `sm4-table-sbox` 时由 T-table 直接合并 τ+L，此函数不再被调用。
#[inline(always)]
#[cfg(not(feature = "sm4-table-sbox"))]
pub(crate) fn tau(a: u32) -> u32 {
    let b0 = super::sbox_bitsliced::sbox_ct((a >> 24) as u8) as u32;
    let b1 = super::sbox_bitsliced::sbox_ct(((a >> 16) & 0xFF) as u8) as u32;
    let b2 = super::sbox_bitsliced::sbox_ct(((a >> 8) & 0xFF) as u8) as u32;
    let b3 = super::sbox_bitsliced::sbox_ct((a & 0xFF) as u8) as u32;
    (b0 << 24) | (b1 << 16) | (b2 << 8) | b3
}

/// 线性变换 L（加密用）
#[inline]
#[cfg(not(feature = "sm4-table-sbox"))]
pub(crate) fn linear_l(b: u32) -> u32 {
    b ^ rotl32(b, 2) ^ rotl32(b, 10) ^ rotl32(b, 18) ^ rotl32(b, 24)
}

/// 线性变换 L'（密钥扩展用）
#[inline]
#[cfg(not(feature = "sm4-table-sbox"))]
pub(crate) fn linear_l_prime(b: u32) -> u32 {
    b ^ rotl32(b, 13) ^ rotl32(b, 23)
}

/// 合成变换 T（加密用）
///
/// feature 路由优先级：T-table（合并查表） > 查表 S-box > bitsliced
#[inline(always)]
pub(crate) fn transform_t(a: u32) -> u32 {
    #[cfg(feature = "sm4-table-sbox")]
    {
        // T-table 合并 S-box + L，单次操作从 ~48 降到 ~7 条指令
        super::ttable::transform_t_ttable(a)
    }

    #[cfg(not(feature = "sm4-table-sbox"))]
    {
        linear_l(tau(a))
    }
}

/// 合成变换 T'（密钥扩展用）
#[inline(always)]
pub(crate) fn transform_t_prime(a: u32) -> u32 {
    #[cfg(feature = "sm4-table-sbox")]
    {
        super::ttable::transform_t_prime_ttable(a)
    }

    #[cfg(not(feature = "sm4-table-sbox"))]
    {
        linear_l_prime(tau(a))
    }
}
