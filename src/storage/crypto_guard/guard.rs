//! 国密加密守卫核心实现
//!
//! 提供 SM3 哈希、SM2 签名/验签、SM9 密钥封装等加密功能。
//! 支持 GPU 加速的批量操作。
//!
//! GPU 批量算法（batch_sign / batch_wrap_key）的实现已拆分到 guard_helpers.rs。
//!
//! 实现成熟度: [Partial]

use super::guard_helpers;
use crate::crypto::sm2::{Sm2KeyPair, Sm2Signature};
use crate::crypto::sm3::Sm3Hash;
use crate::crypto::sm9::Sm9MasterKey;
use crate::error::{PksError, PksResult};
use std::collections::BTreeMap;
use zeroize::{Zeroize, ZeroizeOnDrop};

/// SM3 哈希大小
pub const SM3_HASH_SIZE: usize = 32;

/// SM2 签名大小
pub const SM2_SIG_SIZE: usize = 64;

const CURRENT_KEY_VERSION: u32 = 1;
const KEY_VERSION_HEADER_SIZE: usize = 4;

/// 国密加密守卫
///
/// 安全：sm2_keypair / sm9_master 在 Drop 时通过 ZeroizeOnDrop 自动清零。
pub struct CryptoGuard {
    /// SM2 签名密钥对
    sm2_keypair: Sm2KeyPair,
    /// SM9 主密钥
    sm9_master: Sm9MasterKey,
    key_ring: BTreeMap<u32, [u8; 32]>,
    key_version: u32,
    /// 是否启用完整性校验
    integrity_enabled: bool,
    /// 是否启用签名
    sign_enabled: bool,
}

impl Zeroize for CryptoGuard {
    fn zeroize(&mut self) {
        for key in self.key_ring.values_mut() {
            key.zeroize();
        }
        self.key_version.zeroize();
    }
}

impl ZeroizeOnDrop for CryptoGuard {}

impl Drop for CryptoGuard {
    fn drop(&mut self) {
        self.zeroize();
    }
}

impl CryptoGuard {
    fn new_key_ring(key_version: u32, sm9_master: &Sm9MasterKey) -> BTreeMap<u32, [u8; 32]> {
        let mut key_ring = BTreeMap::new();
        key_ring.insert(key_version, sm9_master.master_private.to_bytes_be());
        key_ring.insert(0, sm9_master.master_private.to_bytes_be());
        key_ring
    }

    /// 创建新的加密守卫（随机密钥）
    pub fn new() -> PksResult<Self> {
        let sm9_master = Sm9MasterKey::generate()?;
        let key_ring = Self::new_key_ring(CURRENT_KEY_VERSION, &sm9_master);
        Ok(Self {
            sm2_keypair: Sm2KeyPair::generate()?,
            sm9_master,
            key_ring,
            key_version: CURRENT_KEY_VERSION,
            integrity_enabled: true,
            sign_enabled: false,
        })
    }

    /// 从种子创建确定性加密守卫
    ///
    /// 使用 GM/T 0009 标准 KDF（计数器模式 SM3）从种子派生 SM2/SM9 私钥，
    /// 确保相同种子始终产生相同密钥对，避免 save/load 密钥不一致。
    /// KDF 包含全零块检测，比单轮 SM3 更安全（防 hash-to-all-zero 退化）。
    pub fn from_seed(seed: &[u8]) -> PksResult<Self> {
        let sm2_priv = crate::crypto::kdf::kdf(&[seed, b"sm2"].concat(), 32)?;
        let sm9_priv_raw = crate::crypto::kdf::kdf(&[seed, b"sm9"].concat(), 32)?;
        // KDF 输出是 256 位，可能 ≥ SM9 曲线阶数 n。
        // from_private_key 会拒绝 ks ≥ n，导致确定性种子不稳定失败。
        // 按 GM/T 0044 约束 ks ∈ [1, n-1]：mod (n-1) 后 +1，保证非零且在域内。
        let sm9_priv = {
            use crate::crypto::big_int::{U256, U512};
            use crate::crypto::ec::Sm9Curve;
            let ks = U256::from_bytes_be(&sm9_priv_raw)?;
            let curve = Sm9Curve::params();
            let n = &curve.n;
            // ks mod (n-1) → [0, n-2]，+1 → [1, n-1]
            let n_minus_1 = n.sub_mod(&U256::ONE, n);
            let ks_u512 = U512::from_u256(U256::ZERO, ks);
            let (_, remainder) = ks_u512.div_rem(&n_minus_1);
            let ks_valid = remainder.add_mod(&U256::ONE, n);
            ks_valid.to_bytes_be().to_vec()
        };
        let sm9_master = Sm9MasterKey::from_private_key(&sm9_priv)?;
        let key_ring = Self::new_key_ring(0, &sm9_master);
        Ok(Self {
            sm2_keypair: Sm2KeyPair::from_private_key(&sm2_priv)?,
            sm9_master,
            key_ring,
            key_version: 0,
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

    /// 批量 SM3 哈希（A78：使用 smart_batch_hash 自动路由 GPU/CPU，
    /// 并通过 RL 反馈回路上报实际吞吐供 UCB1 学习最优阈值）
    pub fn batch_hash(&self, data: &[&[u8]]) -> Vec<[u8; SM3_HASH_SIZE]> {
        Sm3Hash::smart_batch_hash(data)
    }

    /// SM2 签名
    pub fn sign(&self, data: &[u8]) -> PksResult<Sm2Signature> {
        Sm2Signature::sign(&self.sm2_keypair, data)
    }

    /// SM2 验签
    pub fn verify(&self, data: &[u8], sig: &Sm2Signature) -> bool {
        Sm2Signature::verify(&self.sm2_keypair.public_key, data, sig)
    }

    /// 批量 SM2 签名（GPU 加速标量乘法）— 实现见 guard_helpers::batch_sign_impl
    pub fn batch_sign(&self, messages: &[&[u8]]) -> PksResult<Vec<Sm2Signature>> {
        guard_helpers::batch_sign_impl(&self.sm2_keypair, messages)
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
        self.wrap_key_versioned(user_id, key_length)
            .map(|(key, encapsulation, _)| (key, encapsulation))
    }

    /// 带 key_version 头的 SM9 密钥封装
    pub fn wrap_key_versioned(
        &self,
        user_id: &[u8],
        key_length: usize,
    ) -> PksResult<(Vec<u8>, Vec<u8>, u32)> {
        let (key, mut encapsulation) =
            crate::crypto::sm9::sm9_wrap(&self.sm9_master.master_public, user_id, key_length)?;
        let mut versioned = Vec::with_capacity(KEY_VERSION_HEADER_SIZE + encapsulation.len());
        versioned.extend_from_slice(&self.key_version.to_be_bytes());
        versioned.append(&mut encapsulation);
        Ok((key, versioned, self.key_version))
    }

    pub fn unwrap_key(
        &self,
        user_id: &[u8],
        encapsulation: &[u8],
        key_length: usize,
    ) -> PksResult<Vec<u8>> {
        let (key_version, body) = self.split_key_version(encapsulation);
        let key_material = self.key_ring.get(&key_version).ok_or_else(|| {
            PksError::CryptoError(format!("未知 crypto_guard key_version: {}", key_version))
        })?;
        let sm9_master = Sm9MasterKey::from_private_key(key_material)?;
        crate::crypto::sm9::sm9_unwrap(&sm9_master.master_public, body, key_length, user_id)
    }

    pub fn rotate_key(&mut self, new_key: &[u8]) -> PksResult<u32> {
        if new_key.len() != 32 {
            return Err(PksError::CryptoError(
                "crypto_guard rotate_key 需要 32 字节 SM9 主私钥".into(),
            ));
        }
        let sm9_master = Sm9MasterKey::from_private_key(new_key)?;
        let new_version = self
            .key_version
            .checked_add(1)
            .ok_or_else(|| PksError::CryptoError("crypto_guard key_version 已达到上限".into()))?;
        self.key_ring.insert(
            self.key_version,
            self.sm9_master.master_private.to_bytes_be(),
        );
        self.key_ring.insert(
            new_version,
            new_key.try_into().map_err(|_| {
                PksError::CryptoError("crypto_guard rotate_key 需要 32 字节 SM9 主私钥".into())
            })?,
        );
        self.sm9_master = sm9_master;
        self.key_version = new_version;
        Ok(new_version)
    }

    pub fn current_key_version(&self) -> u32 {
        self.key_version
    }

    fn split_key_version<'a>(&self, encapsulation: &'a [u8]) -> (u32, &'a [u8]) {
        if encapsulation.len() == 65 {
            return (0, encapsulation);
        }
        if encapsulation.len() >= KEY_VERSION_HEADER_SIZE + 65 {
            let mut buf = [0u8; KEY_VERSION_HEADER_SIZE];
            buf.copy_from_slice(&encapsulation[..KEY_VERSION_HEADER_SIZE]);
            return (
                u32::from_be_bytes(buf),
                &encapsulation[KEY_VERSION_HEADER_SIZE..],
            );
        }
        (0, encapsulation)
    }

    /// 批量 SM9 密钥封装（GPU 加速）— 实现见 guard_helpers::batch_wrap_key_impl
    pub fn batch_wrap_key(
        &self,
        user_ids: &[&[u8]],
        key_length: usize,
    ) -> PksResult<Vec<(Vec<u8>, Vec<u8>)>> {
        self.batch_wrap_key_versioned(user_ids, key_length)
            .map(|items| {
                items
                    .into_iter()
                    .map(|(key, versioned_enc, _)| {
                        // batch_wrap_key_versioned 在封装前加了 4 字节版本头，
                        // 此公共 API 返回纯封装数据（剥离版本头，保持 SM9 标准 65 字节）。
                        let enc = if versioned_enc.len() >= KEY_VERSION_HEADER_SIZE {
                            versioned_enc[KEY_VERSION_HEADER_SIZE..].to_vec()
                        } else {
                            versioned_enc
                        };
                        (key, enc)
                    })
                    .collect()
            })
    }

    // 三元组（key, versioned_encapsulation, version）为一次性包装输出，语义紧凑不宜拆
    #[allow(clippy::type_complexity)]
    pub fn batch_wrap_key_versioned(
        &self,
        user_ids: &[&[u8]],
        key_length: usize,
    ) -> PksResult<Vec<(Vec<u8>, Vec<u8>, u32)>> {
        guard_helpers::batch_wrap_key_impl(&self.sm9_master, user_ids, key_length).map(|items| {
            items
                .into_iter()
                .map(|(key, mut encapsulation)| {
                    let mut versioned =
                        Vec::with_capacity(KEY_VERSION_HEADER_SIZE + encapsulation.len());
                    versioned.extend_from_slice(&self.key_version.to_be_bytes());
                    versioned.append(&mut encapsulation);
                    (key, versioned, self.key_version)
                })
                .collect()
        })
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
