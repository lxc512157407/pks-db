//! ZA 值计算（自 key.rs 1:1 下沉）：get_za_prefix_state + compute_za。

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
use super::super::super::big_int::U256;
use super::super::super::ec::{EcPoint, Sm2Curve};
use super::super::super::field::Fp;
use super::super::super::rng;
use super::super::super::sm3::Sm3Hash;
use super::super::sign::Sm2Signature;
use crate::error::{PksError, PksResult};
use std::sync::OnceLock;
use zeroize::ZeroizeOnDrop;
use super::keypair::DEFAULT_ID;

/// 获取 ZA 常量前缀的预计算中间状态（懒加载）
pub(crate) fn get_za_prefix_state() -> &'static ([u32; 8], [u8; 64], usize, u64) {
    SM3_ZA_CONST_PREFIX.get_or_init(|| {
        let curve = Sm2Curve::params();
        let id = DEFAULT_ID;
        let id_bits = id.len() * 8;
        let entl = (id_bits as u16).to_be_bytes();

        let mut hasher = Sm3Hash::new();
        hasher.update(&entl);
        hasher.update(id);
        hasher.update(&curve.a.to_bytes_be());
        hasher.update(&curve.b.to_bytes_be());
        hasher.update(&curve.gx.to_bytes_be());
        hasher.update(&curve.gy.to_bytes_be());

        (hasher.state, hasher.buf, hasher.buf_len, hasher.total_len)
    })
}

/// 计算用户标识杂凑值 ZA
/// ZA = SM3(ENTL || ID || a || b || Gx || Gy || Px || Py)
pub fn compute_za(public_key: &EcPoint, id: &[u8]) -> PksResult<[u8; 32]> {
    let curve = Sm2Curve::params();
    let id_bits = id
        .len()
        .checked_mul(8)
        .ok_or_else(|| PksError::ValidationError("ID length overflow".into()))?;
    if id_bits > u16::MAX as usize {
        return Err(PksError::ValidationError(pks_common::i18n::msg(
            "ID length {0} exceeds SM2 limit {1} bytes",
            &[&id.len().to_string(), "8191"],
        )));
    }
    let entl = (id_bits as u16).to_be_bytes();

    let mut hasher = Sm3Hash::new();
    hasher.update(&entl);
    hasher.update(id);
    hasher.update(&curve.a.to_bytes_be());
    hasher.update(&curve.b.to_bytes_be());
    hasher.update(&curve.gx.to_bytes_be());
    hasher.update(&curve.gy.to_bytes_be());
    hasher.update(&public_key.x.v.to_bytes_be());
    hasher.update(&public_key.y.v.to_bytes_be());
    Ok(hasher.finalize())
}

static SM3_ZA_CONST_PREFIX: OnceLock<([u32; 8], [u8; 64], usize, u64)> = OnceLock::new();

