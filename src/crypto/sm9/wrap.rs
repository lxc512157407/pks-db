//! SM9 密钥封装与解封
//!
//! 基于 GM/T 0044-2025 国家标准。
//! 使用 R-ate 配对实现基于标识的密钥封装/解封。
//!
//! 实现成熟度: [Partial]（算法已实现并带 `sm9_pairing_available` 守卫，但 G2 运算存在已知 bug，配对正常路径未充分验证）

use super::super::big_int::U256;
use super::super::constant_time::crypto_retry_backoff;
use super::super::ec::{EcPoint, Sm9Curve};
use super::super::field::{Fp, Fp12};
use super::super::rng;
use super::g2::EcPoint2;
use super::key::{fp12_to_bytes, kdf};
use crate::error::{PksError, PksResult};

/// SM9 密钥封装（加密）
///
/// 步骤：
/// 1. 计算 g = e(P1, Ppub)
/// 2. 生成随机 r，R = [r]·P1
/// 3. w = g^r
/// 4. K = KDF(w || ID, klen)
/// 5. 输出 (K, R 的编码)
pub fn sm9_wrap(
    master_public: &EcPoint2,
    id: &[u8],
    key_length: usize,
) -> PksResult<(Vec<u8>, Vec<u8>)> {
    if !super::pairing::sm9_pairing_available() {
        return Err(PksError::InvalidOperation(
            "SM9 密钥封装需要标准 G1×G2 非退化配对，当前构建未实现 G2/Fp2 点模型".into(),
        ));
    }
    let curve = Sm9Curve::params();
    let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

    // 1. g = e(P1, Ppub) — H49 修复：使用 G2 版本配对。
    // Phase 3E：该值只依赖公开主公钥，确定且无随机数，走进程级小缓存。
    let g_gt = super::key::compute_g_precomp(&curve, master_public);
    sm9_wrap_with_g(&g1, &g_gt, id, key_length, &curve)
}

pub(crate) fn sm9_wrap_with_g_precomp(
    g_precomp: &Fp12,
    id: &[u8],
    key_length: usize,
) -> PksResult<(Vec<u8>, Vec<u8>)> {
    if !super::pairing::sm9_pairing_available() {
        return Err(PksError::InvalidOperation(
            "SM9 密钥封装需要标准 G1×G2 非退化配对，当前构建未实现 G2/Fp2 点模型".into(),
        ));
    }
    let curve = Sm9Curve::params();
    let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
    sm9_wrap_with_g(&g1, g_precomp, id, key_length, &curve)
}

fn sm9_wrap_with_g(
    g1: &EcPoint,
    g_gt: &Fp12,
    id: &[u8],
    key_length: usize,
    curve: &Sm9Curve,
) -> PksResult<(Vec<u8>, Vec<u8>)> {
    // H53 修复：添加最大重试次数，防止无限循环
    const MAX_RETRIES: usize = 100;
    for retry in 0..MAX_RETRIES {
        // S2.8: 重试添加指数退避，避免随机源异常时高频忙等
        crypto_retry_backoff(retry);

        let mut r_bytes = [0u8; 32];
        rng::fill_random(&mut r_bytes)?;
        let r = U256::from_bytes_be(&r_bytes)?;
        if r.is_zero() || !r.lt(&curve.n) {
            continue;
        }

        // 2. R = [r]·P1
        let r_point = super::pairing::scalar_mul_ec(&r, &g1, &curve);

        // 3. w = g^r
        let w = g_gt.pow(&r);

        // 4. K = KDF(w || ID, klen)
        let w_bytes = fp12_to_bytes(&w);
        let kdf_input = [w_bytes.as_slice(), id].concat();
        let key = kdf(&kdf_input, key_length);

        // 5. 封装数据 = R 的编码（65 字节）
        let mut encapsulation = Vec::with_capacity(65);
        encapsulation.push(0x04);
        encapsulation.extend_from_slice(&r_point.x.v.to_bytes_be());
        encapsulation.extend_from_slice(&r_point.y.v.to_bytes_be());

        return Ok((key, encapsulation));
    }
    Err(PksError::CryptoError(
        "SM9 密钥封装随机数生成失败（超过最大重试次数）".into(),
    ))
}

/// SM9 密钥解封（解密）
///
/// 步骤：
/// 1. 解析 R
/// 2. w' = e(R, Ppub)  （利用双线性配对的同态性：e([r]·P1, Ppub) = e(P1, Ppub)^r = g^r = w）
/// 3. K = KDF(w' || ID, klen)
pub fn sm9_unwrap(
    master_public: &EcPoint2,
    encapsulation: &[u8],
    key_length: usize,
    user_id: &[u8],
) -> PksResult<Vec<u8>> {
    if !super::pairing::sm9_pairing_available() {
        return Err(PksError::InvalidOperation(
            "SM9 密钥解封需要标准 G1×G2 非退化配对，当前构建未实现 G2/Fp2 点模型".into(),
        ));
    }
    if encapsulation.len() != 65 || encapsulation[0] != 0x04 {
        return Err(PksError::CryptoError(
            "SM9 封装数据格式错误：长度应为 65 字节且首字节为 0x04".into(),
        ));
    }

    let curve = Sm9Curve::params();
    let r_x = U256::from_bytes_be(&encapsulation[1..33])?;
    let r_y = U256::from_bytes_be(&encapsulation[33..65])?;
    let r_point = EcPoint::new(Fp::new(r_x, curve.p), Fp::new(r_y, curve.p));

    // 2. w' = e(R, Ppub)（G1×G2 配对，与 wrap 中 e(P1, Ppub)^r 一致）
    let w = super::pairing::sm9_pairing(&r_point, master_public, &curve);

    // 3. K = KDF(w || ID, klen)
    let w_bytes = fp12_to_bytes(&w);
    let kdf_input = [w_bytes.as_slice(), user_id].concat();
    Ok(kdf(&kdf_input, key_length))
}
