//! 国密加密守卫核心实现
//!
//! 提供 SM3 哈希、SM2 签名/验签、SM9 密钥封装等加密功能。
//! 支持 GPU 加速的批量操作。

use crate::crypto::sm2::{Sm2KeyPair, Sm2Signature};
use crate::crypto::sm3::Sm3Hash;
use crate::crypto::sm9::Sm9MasterKey;
use crate::error::PksResult;

/// SM3 哈希大小
pub const SM3_HASH_SIZE: usize = 32;

/// SM2 签名大小
pub const SM2_SIG_SIZE: usize = 64;

/// 国密加密守卫
pub struct CryptoGuard {
    /// SM2 签名密钥对
    sm2_keypair: Sm2KeyPair,
    /// SM9 主密钥
    sm9_master: Sm9MasterKey,
    /// 是否启用完整性校验
    integrity_enabled: bool,
    /// 是否启用签名
    sign_enabled: bool,
}

impl CryptoGuard {
    /// 创建新的加密守卫
    pub fn new() -> PksResult<Self> {
        Ok(Self {
            sm2_keypair: Sm2KeyPair::generate()?,
            sm9_master: Sm9MasterKey::generate()?,
            integrity_enabled: true,
            sign_enabled: false,
        })
    }

    /// 从环境变量创建（PKSDB_CRYPTO_GUARD=1 启用）
    pub fn from_env() -> PksResult<Option<Self>> {
        if std::env::var("PKSDB_CRYPTO_GUARD").ok().as_deref() == Some("1") {
            Ok(Some(Self::new()?))
        } else {
            Ok(None)
        }
    }

    /// 计算 SM3 哈希（数据完整性校验）
    pub fn hash_data(&self, data: &[u8]) -> [u8; SM3_HASH_SIZE] {
        Sm3Hash::hash(data)
    }

    /// 批量 SM3 哈希
    pub fn batch_hash(&self, data: &[&[u8]]) -> Vec<[u8; SM3_HASH_SIZE]> {
        Sm3Hash::batch_hash(data)
    }

    /// SM2 签名
    pub fn sign(&self, data: &[u8]) -> PksResult<Sm2Signature> {
        Sm2Signature::sign(&self.sm2_keypair, data)
    }

    /// SM2 验签
    pub fn verify(&self, data: &[u8], sig: &Sm2Signature) -> bool {
        Sm2Signature::verify(&self.sm2_keypair.public_key, data, sig)
    }

    /// 批量 SM2 签名（GPU 加速标量乘法）
    pub fn batch_sign(&self, messages: &[&[u8]]) -> PksResult<Vec<Sm2Signature>> {
        use crate::crypto::big_int::U256;
        use crate::crypto::ec::Sm2Curve;
        use crate::crypto::rng;
        use crate::crypto::sm2::compute_za;
        use crate::storage::gpu;

        let curve = Sm2Curve::params();
        let default_id = b"1234567890ABCDEF";
        let za = compute_za(&self.sm2_keypair.public_key, default_id)?;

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
        let mul_result = gpu::batch_sm2_scalar_mul(&k_u32_scalars, &g_u32_x, &g_u32_y);

        let mut signatures = Vec::with_capacity(n);
        for i in 0..n {
            if valid[i] && mul_result.result_inf[i] == 0 {
                let x1 = U256::from_u32_slice(&mul_result.result_x[i * 8..(i + 1) * 8])?;
                let e = &e_values[i];
                let r = e.add_mod(&x1, &curve.n);
                if r.is_zero() {
                    valid[i] = false;
                    continue;
                }
                let r_plus_d = r.add_mod(&self.sm2_keypair.private_key, &curve.n);
                if r_plus_d.is_zero() {
                    valid[i] = false;
                    continue;
                }
                let one_plus_d = U256::ONE.add_mod(&self.sm2_keypair.private_key, &curve.n);
                let one_plus_d_inv = one_plus_d.inv_mod(&curve.n);
                let r_times_d = r.mul_mod(&self.sm2_keypair.private_key, &curve.n);
                let k_minus_rd = k_values[i].sub_mod(&r_times_d, &curve.n);
                let s = one_plus_d_inv.mul_mod(&k_minus_rd, &curve.n);
                if s.is_zero() {
                    valid[i] = false;
                    continue;
                }
                signatures.push(Sm2Signature { r, s });
            }
        }

        for i in 0..n {
            if !valid[i] {
                signatures.push(Sm2Signature::sign(&self.sm2_keypair, messages[i])?);
            }
        }

        Ok(signatures)
    }

    /// SM9 生成用户密钥
    pub fn generate_user_key(&self, user_id: &[u8]) -> PksResult<crate::crypto::sm9::Sm9UserKey> {
        self.sm9_master.generate_user_key(user_id)
    }

    /// SM9 数字签名（A57: 暴露签名接口，使用固定标识 "pksdb_sm9"）
    ///
    /// 签名序列化格式：h(32B) + s.x(32B) + s.y(32B) + infinity(1B) = 97B
    pub fn sm9_sign(&self, data: &[u8]) -> PksResult<Vec<u8>> {
        let user_key = self.generate_user_key(b"pksdb_sm9")?;
        let sig = crate::crypto::sm9::Sm9Signature::sign(&user_key, data)?;
        let mut bytes = Vec::with_capacity(97);
        bytes.extend_from_slice(&sig.h.to_bytes_be());
        bytes.extend_from_slice(&sig.s.x.v.to_bytes_be());
        bytes.extend_from_slice(&sig.s.y.v.to_bytes_be());
        bytes.push(if sig.s.infinity { 1 } else { 0 });
        Ok(bytes)
    }

    /// SM9 验签（A57: 暴露验签接口）
    pub fn sm9_verify(&self, signature: &[u8], data: &[u8]) -> PksResult<bool> {
        if signature.len() < 97 {
            return Ok(false);
        }
        let curve = crate::crypto::ec::Sm9Curve::params();
        let mut h_buf = [0u8; 32];
        let mut sx_buf = [0u8; 32];
        let mut sy_buf = [0u8; 32];
        h_buf.copy_from_slice(&signature[0..32]);
        sx_buf.copy_from_slice(&signature[32..64]);
        sy_buf.copy_from_slice(&signature[64..96]);
        let h = crate::crypto::big_int::U256::from_bytes_be(&h_buf)?;
        let sx = crate::crypto::big_int::U256::from_bytes_be(&sx_buf)?;
        let sy = crate::crypto::big_int::U256::from_bytes_be(&sy_buf)?;
        let infinity = signature[96] != 0;
        let s = crate::crypto::ec::EcPoint {
            x: crate::crypto::field::Fp::new(sx, curve.p),
            y: crate::crypto::field::Fp::new(sy, curve.p),
            infinity,
        };
        let sig = crate::crypto::sm9::Sm9Signature { h, s };
        Ok(crate::crypto::sm9::Sm9Signature::verify(
            &self.sm9_master.master_public,
            b"pksdb_sm9",
            data,
            &sig,
        ))
    }

    /// SM9 密钥封装
    pub fn wrap_key(&self, user_id: &[u8], key_length: usize) -> PksResult<(Vec<u8>, Vec<u8>)> {
        crate::crypto::sm9::sm9_wrap(&self.sm9_master.master_public, user_id, key_length)
    }

    /// 批量 SM9 密钥封装（GPU 加速）
    pub fn batch_wrap_key(
        &self,
        user_ids: &[&[u8]],
        key_length: usize,
    ) -> PksResult<Vec<(Vec<u8>, Vec<u8>)>> {
        use crate::crypto::big_int::U256;
        use crate::crypto::ec::Sm2Curve;
        use crate::crypto::rng;
        use crate::storage::gpu;

        let curve = Sm2Curve::params();
        let n = user_ids.len();
        if n == 0 {
            return Ok(vec![]);
        }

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
        let ppub_u32_x = {
            let mut buf = [0u32; 8];
            // H49 修复：EcPoint2 使用 Fp2 (a + bi)，取实部 a 的值部分
            self.sm9_master.master_public.x.a.v.to_u32_slice(&mut buf)?;
            buf
        };
        let ppub_u32_y = {
            let mut buf = [0u32; 8];
            // H49 修复：EcPoint2 使用 Fp2 (a + bi)，取实部 a 的值部分
            self.sm9_master.master_public.y.a.v.to_u32_slice(&mut buf)?;
            buf
        };

        let r_g = gpu::batch_sm9_scalar_mul(&r_u32_scalars, &g_u32_x, &g_u32_y);
        let r_ppub = gpu::batch_sm9_scalar_mul(&r_u32_scalars, &ppub_u32_x, &ppub_u32_y);

        let mut results = Vec::with_capacity(n);
        // 循环体访问多个 GPU 结果数组，保留索引循环
        #[allow(clippy::needless_range_loop)]
        for i in 0..n {
            if r_g.result_inf[i] != 0 || r_ppub.result_inf[i] != 0 {
                results.push(crate::crypto::sm9::sm9_wrap(
                    &self.sm9_master.master_public,
                    user_ids[i],
                    key_length,
                )?);
                continue;
            }

            let rx = U256::from_u32_slice(&r_g.result_x[i * 8..(i + 1) * 8])?;
            let ry = U256::from_u32_slice(&r_g.result_y[i * 8..(i + 1) * 8])?;
            let mut encapsulation = Vec::with_capacity(65);
            encapsulation.push(0x04);
            encapsulation.extend_from_slice(&rx.to_bytes_be());
            encapsulation.extend_from_slice(&ry.to_bytes_be());

            let qx = U256::from_u32_slice(&r_ppub.result_x[i * 8..(i + 1) * 8])?;
            let qy = U256::from_u32_slice(&r_ppub.result_y[i * 8..(i + 1) * 8])?;

            let kdf_input = [
                qx.to_bytes_be().to_vec(),
                qy.to_bytes_be().to_vec(),
                user_ids[i].to_vec(),
            ]
            .concat();
            let key = super::integrity::sm9_kdf(&kdf_input, key_length);
            results.push((key, encapsulation));
        }

        Ok(results)
    }

    /// 获取 SM2 公钥
    pub fn sm2_public_key(&self) -> &crate::crypto::ec::EcPoint {
        &self.sm2_keypair.public_key
    }

    /// 获取 SM9 主公钥（G2 点，H49）
    pub fn sm9_public_key(&self) -> &crate::crypto::sm9::g2::EcPoint2 {
        &self.sm9_master.master_public
    }

    /// 是否启用完整性校验
    pub fn is_integrity_enabled(&self) -> bool {
        self.integrity_enabled
    }

    /// 是否启用签名
    pub fn is_sign_enabled(&self) -> bool {
        self.sign_enabled
    }

    /// 启用/禁用签名
    pub fn set_sign_enabled(&mut self, enabled: bool) {
        self.sign_enabled = enabled;
    }
}
