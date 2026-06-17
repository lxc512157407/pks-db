//! SM2 数字签名（签名与验签）
//!
//! 基于 GB/T 32918.2-2016 国家标准。

use super::super::big_int::U256;
use super::super::ec::{EcPoint, Sm2Curve};
use super::super::rng;
use super::super::sm3::Sm3Hash;
use super::key::Sm2KeyPair;
use super::key::{compute_za, DEFAULT_ID};
use crate::error::PksResult;

/// SM2 数字签名
#[derive(Debug, Clone)]
pub struct Sm2Signature {
    pub r: U256,
    pub s: U256,
}

impl Sm2Signature {
    /// 签名
    pub fn sign(keypair: &Sm2KeyPair, message: &[u8]) -> PksResult<Self> {
        Self::sign_with_id(keypair, message, DEFAULT_ID)
    }

    /// 带用户标识的签名
    pub fn sign_with_id(keypair: &Sm2KeyPair, message: &[u8], id: &[u8]) -> PksResult<Self> {
        let curve = Sm2Curve::params();
        let g = curve.generator();

        // ZA = SM3(ENTL || ID || a || b || Gx || Gy || Px || Py)
        let za = compute_za(&keypair.public_key, id)?;

        // e = SM3(ZA || M)
        let mut hasher = Sm3Hash::new();
        hasher.update(&za);
        hasher.update(message);
        let e_hash = hasher.finalize();
        let e = U256::from_bytes_be(&e_hash)?;

        // H48 修复：添加最大重试次数，防止 CSPRNG 故障时无限循环
        const MAX_RETRIES: usize = 100;
        for _ in 0..MAX_RETRIES {
            // 生成随机数 k ∈ [1, n-1]
            let mut k_bytes = [0u8; 32];
            rng::fill_random(&mut k_bytes)?;
            let k = U256::from_bytes_be(&k_bytes)?;
            if k.is_zero() || !k.lt(&curve.n) {
                continue;
            }

            // (x1, y1) = kG
            let point = curve.scalar_mul(&k, &g);
            let x1 = point.x.v;

            // r = (e + x1) mod n
            let r = e.add_mod(&x1, &curve.n);
            if r.is_zero() {
                continue;
            }

            let r_plus_d = r.add_mod(&keypair.private_key, &curve.n);
            if r_plus_d.is_zero() {
                continue;
            }

            // s = ((1 + d)^(-1) * (k - r*d)) mod n
            let one_plus_d = U256::ONE.add_mod(&keypair.private_key, &curve.n);
            let one_plus_d_inv = one_plus_d.inv_mod(&curve.n);
            let r_times_d = r.mul_mod(&keypair.private_key, &curve.n);
            let k_minus_rd = k.sub_mod(&r_times_d, &curve.n);
            let s = one_plus_d_inv.mul_mod(&k_minus_rd, &curve.n);
            if s.is_zero() {
                continue;
            }

            return Ok(Self { r, s });
        }
        Err(crate::error::PksError::CryptoError(
            "SM2 签名随机数生成失败（超过最大重试次数）".into(),
        ))
    }

    /// 验签
    pub fn verify(public_key: &EcPoint, message: &[u8], sig: &Sm2Signature) -> bool {
        Self::verify_with_id(public_key, message, sig, DEFAULT_ID)
    }

    /// 带用户标识的验签
    pub fn verify_with_id(
        public_key: &EcPoint,
        message: &[u8],
        sig: &Sm2Signature,
        id: &[u8],
    ) -> bool {
        let curve = Sm2Curve::params();

        // 检查 r, s ∈ [1, n-1]
        if sig.r.is_zero() || sig.s.is_zero() {
            return false;
        }
        if !sig.r.lt(&curve.n) || !sig.s.lt(&curve.n) {
            return false;
        }

        // ZA
        let za = match compute_za(public_key, id) {
            Ok(za) => za,
            Err(_) => return false,
        };

        // e = SM3(ZA || M)
        let mut hasher = Sm3Hash::new();
        hasher.update(&za);
        hasher.update(message);
        let e_hash = hasher.finalize();
        let e = match U256::from_bytes_be(&e_hash) {
            Ok(e) => e,
            Err(_) => return false,
        };

        // t = (r + s) mod n
        let t = sig.r.add_mod(&sig.s, &curve.n);
        if t.is_zero() {
            return false;
        }

        // (x1, y1) = sG + tP
        let g = curve.generator();
        let sg = curve.scalar_mul(&sig.s, &g);
        let tp = curve.scalar_mul(&t, public_key);
        let point = curve.add(&sg, &tp);

        if point.is_infinity() {
            return false;
        }

        // 验证 r == (e + x1) mod n
        let expected_r = e.add_mod(&point.x.v, &curve.n);
        sig.r == expected_r
    }

    /// 转为字节（r || s，各 32 字节）
    pub fn to_bytes(&self) -> [u8; 64] {
        let mut out = [0u8; 64];
        out[..32].copy_from_slice(&self.r.to_bytes_be());
        out[32..].copy_from_slice(&self.s.to_bytes_be());
        out
    }

    /// 从字节解析
    pub fn from_bytes(bytes: &[u8; 64]) -> PksResult<Self> {
        Ok(Self {
            r: U256::from_bytes_be(&bytes[..32])?,
            s: U256::from_bytes_be(&bytes[32..])?,
        })
    }

    /// 批量验证 SM2 签名（GPU 加速）
    #[allow(dead_code)]
    #[cfg(feature = "gpu")]
    pub fn batch_verify_signatures(
        public_keys: &[EcPoint],
        messages: &[&[u8]],
        signatures: &[Sm2Signature],
    ) -> Vec<bool> {
        super::encrypt::gpu_batch_verify(public_keys, messages, signatures)
    }
}
