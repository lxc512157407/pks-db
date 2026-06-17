//! SM9 数字签名（签名与验签）
//!
//! 基于 GM/T 0044-2025 国家标准。
//! 使用 Tate 配对实现基于标识的数字签名。

use super::super::big_int::U256;
use super::super::ec::{EcPoint, Sm9Curve};
use super::super::field::Fp;
use super::super::rng;
use super::key::{fp12_to_bytes, hash_to_scalar, Sm9UserKey};
use crate::error::{PksError, PksResult};

/// SM9 签名
#[derive(Debug, Clone)]
pub struct Sm9Signature {
    pub h: U256,
    pub s: EcPoint,
}

impl Sm9Signature {
    /// 签名（GM/T 0044 标准算法）
    ///
    /// 步骤：
    /// 1. 计算 g = e(P1, Ppub) ∈ GT
    /// 2. 生成随机 r，计算 w = g^r ∈ GT
    /// 3. h = H2(M || ID || w)
    /// 4. l = (r - h) mod n
    /// 5. S = [l^{-1}] · dB
    pub fn sign(user_key: &Sm9UserKey, message: &[u8]) -> PksResult<Self> {
        if !super::pairing::sm9_pairing_available() {
            return Err(PksError::InvalidOperation(
                "SM9 签名需要标准 G1×G2 非退化配对，当前构建未实现 G2/Fp2 点模型".into(),
            ));
        }
        let curve = Sm9Curve::params();
        let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

        // 1. g = e(P1, Ppub)
        let g_gt = super::pairing::tate_pairing(&g1, &user_key.master_public, &curve);

        // H53 修复：添加最大重试次数，防止无限循环
        const MAX_RETRIES: usize = 100;
        for _ in 0..MAX_RETRIES {
            // 2. 生成随机数 r
            let mut r_bytes = [0u8; 32];
            rng::fill_random(&mut r_bytes)?;
            let r = U256::from_bytes_be(&r_bytes)?;
            if r.is_zero() || !r.lt(&curve.n) {
                continue;
            }

            // w = g^r（GT 中的元素）
            let w = g_gt.pow(&r);

            // 3. h = H2(ID || M || w)
            let w_bytes = fp12_to_bytes(&w);
            let h = hash_to_scalar(
                &[user_key.user_id.as_slice(), message, w_bytes.as_slice()].concat(),
                &curve.n,
            )?;

            // 4. l = r - h mod n
            let l = r.sub_mod(&h, &curve.n);
            if l.is_zero() {
                continue;
            }

            // 5. S = [l^{-1}] · dB
            let l_inv = l.inv_mod(&curve.n);
            let s = super::pairing::scalar_mul_ec(&l_inv, &user_key.private_key, &curve);

            return Ok(Self { h, s });
        }
        Err(PksError::CryptoError(
            "SM9 签名随机数生成失败（超过最大重试次数）".into(),
        ))
    }

    /// 验签（GM/T 0044 标准算法）
    ///
    /// 步骤：
    /// 1. g = e(P1, Ppub)
    /// 2. t = g^h
    /// 3. h1 = H1(ID)
    /// 4. P = [h1]·P1 + Ppub
    /// 5. u = e(S, P)
    /// 6. w' = u · t
    /// 7. 验证 h == H2(ID || M || w')
    pub fn verify(master_public: &EcPoint, id: &[u8], message: &[u8], sig: &Sm9Signature) -> bool {
        if !super::pairing::sm9_pairing_available() {
            return false;
        }
        let curve = Sm9Curve::params();
        let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));

        // 1. g = e(P1, Ppub)
        let g_gt = super::pairing::tate_pairing(&g1, master_public, &curve);

        // 2. t = g^h
        let t = g_gt.pow(&sig.h);

        // 3. h1 = H1(ID)
        let h1 = match hash_to_scalar(id, &curve.n) {
            Ok(h) => h,
            Err(_) => return false,
        };

        // 4. P = [h1]·P1 + Ppub
        let h1_g = super::pairing::scalar_mul_ec(&h1, &g1, &curve);
        let p_point = super::pairing::ec_add(&h1_g, master_public, &curve);

        // 5. u = e(S, P)
        let u = super::pairing::tate_pairing(&sig.s, &p_point, &curve);

        // 6. w' = u · t
        let w_prime = u.mul(&t);

        // 7. 验证 h == H2(ID || M || w')
        let w_bytes = fp12_to_bytes(&w_prime);
        let h_check = match hash_to_scalar(&[id, message, w_bytes.as_slice()].concat(), &curve.n) {
            Ok(h) => h,
            Err(_) => return false,
        };

        sig.h == h_check
    }

    /// 批量验证 SM9 签名（GPU 加速，当 feature = "gpu" 时）
    ///
    /// B56 修复：原实现调用 gpu_batch_tate_pairing 预计算配对值但从未使用，
    /// 且预计算的配对 e(S, Ppub) 与验签所需的 e(S, [h1]·P1+Ppub) 不一致。
    /// 现改为直接逐个调用 verify，并添加 sm9_pairing_available 安全闭锁。
    #[allow(dead_code)]
    #[cfg(feature = "gpu")]
    pub fn batch_verify(
        master_public: &EcPoint,
        ids: &[&[u8]],
        messages: &[&[u8]],
        signatures: &[Sm9Signature],
    ) -> Vec<bool> {
        if !super::pairing::sm9_pairing_available() {
            return vec![false; signatures.len()];
        }

        ids.iter()
            .zip(messages.iter())
            .zip(signatures.iter())
            .map(|((id, msg), sig)| Self::verify(master_public, id, msg, sig))
            .collect()
    }
}
