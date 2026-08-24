//! CryptoGuard 辅助模块 — GPU 加速的批量加密操作
//!
//! 从 guard.rs 拆分，承担两个超长方法（batch_sign / batch_wrap_key）的实现，
//! 主文件仅保留薄包装（thin wrapper），避免 CryptoGuard 私有字段被跨模块访问。
//!
//! 设计权衡：由于 CryptoGuard 字段为私有，无法在另一个模块的 `impl` 中直接访问，
//! 因此采用"自由函数 + 显式传参"模式，把所需密钥引用作为参数传入。

use pks_crypto::crypto::big_int::U256;
use pks_crypto::crypto::ec::Sm2Curve;
use pks_crypto::crypto::rng;
use pks_crypto::crypto::sm2::{DEFAULT_ID, Sm2KeyPair, Sm2Signature, compute_za};
use pks_crypto::crypto::sm3::Sm3Hash;
use pks_crypto::crypto::sm9::{Sm9MasterKey, sm9_wrap};
use pks_common::error::PksResult;
#[cfg(feature = "crypto-gm")]
use pks_crypto::crypto::{batch_sm2_scalar_mul as gpu_batch_sm2_scalar_mul};

/// 批量 SM2 签名实现（GPU 加速标量乘法）。
///
/// 将原 `CryptoGuard::batch_sign` 的方法体抽出为自由函数，
/// 调用方（guard.rs）通过 `&self.sm2_keypair` 显式传入密钥对。
pub(super) fn batch_sign_impl(
    sm2_keypair: &Sm2KeyPair,
    messages: &[&[u8]],
) -> PksResult<Vec<Sm2Signature>> {
    let curve = Sm2Curve::params();
    let za = compute_za(&sm2_keypair.public_key, DEFAULT_ID)?;

    // 预计算每条消息的哈希值 e（SM3(za || msg)），GPU 阶段需要
    let e_values: Vec<U256> = messages
        .iter()
        .map(|msg| {
            let mut hasher = Sm3Hash::new();
            hasher.update(&za);
            hasher.update(msg);
            let e_hash = hasher.finalize();
            U256::from_bytes_be(&e_hash)
        })
        .collect::<Result<Vec<_>, _>>()?;

    let n = messages.len();
    let mut k_values = Vec::with_capacity(n);
    let mut k_u32_scalars = Vec::with_capacity(n * 8);
    let mut valid = vec![true; n];

    // 生成 n 个随机 nonce k ∈ [1, n-1]，转换为 u32 切片供 GPU 批量乘法
    for _i in 0..n {
        let mut k_bytes = [0u8; 32];
        loop {
            rng::fill_random(&mut k_bytes)?;
            let k = U256::from_bytes_be(&k_bytes)?;
            if !k.is_zero() && k.lt(&curve.n) {
                let mut k_u32 = [0u32; 8];
                k.to_u32_slice(&mut k_u32)?;
                k_u32_scalars.extend_from_slice(&k_u32);
                k_values.push(k);
                break;
            }
        }
    }

    // 基点 G 转 u32 切片
    let g_u32_x = {
        let mut buf = [0u32; 8];
        curve.gx.to_u32_slice(&mut buf)?;
        buf
    };
    let g_u32_y = {
        let mut buf = [0u32; 8];
        curve.gy.to_u32_slice(&mut buf)?;
        buf
    };
    let mul_result = gpu_batch_sm2_scalar_mul(&k_u32_scalars, &g_u32_x, &g_u32_y);

    // 逐条计算 r/s：失败则标记 valid=false，最终 fallback 到 CPU 单条签名
    let mut signatures: Vec<Option<Sm2Signature>> = vec![None; n];
    for i in 0..n {
        if valid[i] && mul_result.result_inf[i] == 0 {
            let x1 = U256::from_u32_slice(&mul_result.result_x[i * 8..(i + 1) * 8])?;
            let e = &e_values[i];
            let r = e.add_mod(&x1, &curve.n);
            if r.is_zero() {
                valid[i] = false;
                continue;
            }
            let r_plus_d = r.add_mod(&sm2_keypair.private_key, &curve.n);
            if r_plus_d.is_zero() {
                valid[i] = false;
                continue;
            }
            let one_plus_d = U256::ONE.add_mod(&sm2_keypair.private_key, &curve.n);
            let one_plus_d_inv = one_plus_d.inv_mod(&curve.n);
            let r_times_d = r.mul_mod(&sm2_keypair.private_key, &curve.n);
            let k_minus_rd = k_values[i].sub_mod(&r_times_d, &curve.n);
            let s = one_plus_d_inv.mul_mod(&k_minus_rd, &curve.n);
            if s.is_zero() {
                valid[i] = false;
                continue;
            }
            signatures[i] = Some(Sm2Signature { r, s });
        }
    }

    // 收集结果；GPU 路径失败的逐条用 CPU 重签，保证最终结果完整
    let mut result = Vec::with_capacity(n);
    for i in 0..n {
        let sig = match signatures[i].take() {
            Some(s) => s,
            None => Sm2Signature::sign(sm2_keypair, messages[i])?,
        };
        result.push(sig);
    }

    Ok(result)
}

/// 批量 SM9 密钥封装实现（GPU 加速）。
///
/// 将原 `CryptoGuard::batch_wrap_key` 的方法体抽出为自由函数，
/// 调用方（guard.rs）通过 `&self.sm9_master` 显式传入主密钥。
pub(super) fn batch_wrap_key_impl(
    sm9_master: &Sm9MasterKey,
    user_ids: &[&[u8]],
    key_length: usize,
) -> PksResult<Vec<(Vec<u8>, Vec<u8>)>> {
    let curve = Sm2Curve::params();
    let n = user_ids.len();
    if n == 0 {
        return Ok(vec![]);
    }

    // 生成 n 个随机数 r ∈ [1, n-1]
    let mut r_u32_scalars = Vec::with_capacity(n * 8);
    for _i in 0..n {
        loop {
            let mut r_bytes = [0u8; 32];
            rng::fill_random(&mut r_bytes)?;
            let r = U256::from_bytes_be(&r_bytes)?;
            if !r.is_zero() && r.lt(&curve.n) {
                let mut r_u32 = [0u32; 8];
                r.to_u32_slice(&mut r_u32)?;
                r_u32_scalars.extend_from_slice(&r_u32);
                break;
            }
        }
    }

    // 审计 25 🔴-2 修复：原实现用 [r]Ppub 标量乘法坐标作为 KDF 输入，
    // 但 SM9 wrap 需要配对结果 e(P1,Ppub)^r（Fp12 元素），两者完全不等价。
    // 删除错误的 GPU/CPU 批量路径，统一委托 sm9_wrap（标准配对实现）。
    user_ids
        .iter()
        .map(|&user_id| sm9_wrap(&sm9_master.master_public, user_id, key_length))
        .collect()
}
