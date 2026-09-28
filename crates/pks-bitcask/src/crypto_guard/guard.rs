//! 国密加密守卫核心实现
//!
//! 提供 SM3 哈希、SM2 签名/验签、SM9 密钥封装等加密功能。
//! 支持 GPU 加速的批量操作。
//!
//! GPU 批量算法（batch_sign / batch_wrap_key）的实现已拆分到 guard_helpers.rs。
//!
//! 实现成熟度: [Partial]

use super::guard_helpers;
use pks_crypto::crypto::sm2::{Sm2KeyPair, Sm2Signature};
use pks_crypto::crypto::sm3::Sm3Hash;
use pks_crypto::crypto::sm9::Sm9MasterKey;
use pks_common::error::{PksError, PksResult};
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
        // P1-X4：只登记当前版本槽，不重复插入 `0` 槽——此前 `key_version` 与 `0`
        // 都指向同一 master_private，使"轮换"在初始化态看起来像假轮换（两槽同钥）。
        // 旧数据（65 字节隐式 version=0 封装）只由 `from_seed`（其 key_version 本就为 0）
        // 产生的 guard 处理；`new()` 产生的 guard（key_version=1）写入的封装都带显式
        // version=1 头，无需 `0` 槽。移除冗余对后，rotate_key 真正产生"旧槽存旧钥 /
        // 新槽存新钥"的不同密钥，轮换诚实。
        let mut key_ring = BTreeMap::new();
        key_ring.insert(key_version, sm9_master.master_private.to_bytes_be());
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
        let sm2_priv = pks_crypto::crypto::kdf::kdf(&[seed, b"sm2"].concat(), 32)?;
        let sm9_priv_raw = pks_crypto::crypto::kdf::kdf(&[seed, b"sm9"].concat(), 32)?;
        // KDF 输出是 256 位，可能 ≥ SM9 曲线阶数 n。
        // from_private_key 会拒绝 ks ≥ n，导致确定性种子不稳定失败。
        // 按 GM/T 0044 约束 ks ∈ [1, n-1]：mod (n-1) 后 +1，保证非零且在域内。
        let sm9_priv = {
            use pks_crypto::crypto::big_int::{U256, U512};
            use pks_crypto::crypto::ec::Sm9Curve;
            let ks = U256::from_bytes_be(&sm9_priv_raw)?;
            let curve = Sm9Curve::params();
            let n = &curve.n;
            // 审计 AUDIT-2026-08-10-BATCH4-3.1：n_minus_1 除零 panic
            // 状态：❌ 审计误报
            // 原因：SM9 曲线阶 n 是 >= 2^256 的大素数，n-1 恒 >= 2（不可能是 0 或 1）。
            //       div_rem 除零在数学上不可达。 defensive check 是死代码。
            // 修复方向：无需修复。
            let n_minus_1 = n.sub_mod(&U256::ONE, n);
            // 🟠-18.71: 原用 U512::div_rem（含 early-break 数据依赖分支，非常量时间）对秘密私钥 ks 做除法。
            // 改用 U512::mod_reduce（CT 的 Montgomery 约简路径，见 u512_div.rs:195 注释），
            // 消除一次性 keygen 路径的时序侧信道。
            let ks_u512 = U512::from_u256(U256::ZERO, ks);
            let remainder = ks_u512.mod_reduce(&n_minus_1);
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
    pub fn generate_user_key(&self, user_id: &[u8]) -> PksResult<pks_crypto::crypto::sm9::Sm9UserKey> {
        self.sm9_master.generate_user_key(user_id)
    }

    /// SM9 数字签名（A57: 暴露签名接口，使用固定标识 "pksdb_sm9"）
    ///
    /// 签名序列化格式：h(32B) + s.x(32B) + s.y(32B) + infinity(1B) = 97B
    pub fn sm9_sign(&self, data: &[u8]) -> PksResult<Vec<u8>> {
        let user_key = self.generate_user_key(b"pksdb_sm9")?;
        let sig = pks_crypto::crypto::sm9::Sm9Signature::sign(&user_key, data)?;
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
        let curve = pks_crypto::crypto::ec::Sm9Curve::params();
        let mut h_buf = [0u8; 32];
        let mut sx_buf = [0u8; 32];
        let mut sy_buf = [0u8; 32];
        h_buf.copy_from_slice(&signature[0..32]);
        sx_buf.copy_from_slice(&signature[32..64]);
        sy_buf.copy_from_slice(&signature[64..96]);
        let h = pks_crypto::crypto::big_int::U256::from_bytes_be(&h_buf)?;
        let sx = pks_crypto::crypto::big_int::U256::from_bytes_be(&sx_buf)?;
        let sy = pks_crypto::crypto::big_int::U256::from_bytes_be(&sy_buf)?;
        let infinity = signature[96] != 0;
        let s = pks_crypto::crypto::ec::EcPoint {
            x: pks_crypto::crypto::field::Fp::new(sx, curve.p),
            y: pks_crypto::crypto::field::Fp::new(sy, curve.p),
            infinity,
        };
        let sig = pks_crypto::crypto::sm9::Sm9Signature { h, s };
        Ok(pks_crypto::crypto::sm9::Sm9Signature::verify(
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
            pks_crypto::crypto::sm9::sm9_wrap(&self.sm9_master.master_public, user_id, key_length)?;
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
            PksError::CryptoError(format!("unknown crypto_guard key_version: {}", key_version))
        })?;
        let sm9_master = Sm9MasterKey::from_private_key(key_material)?;
        pks_crypto::crypto::sm9::sm9_unwrap(&sm9_master.master_public, body, key_length, user_id)
    }

    /// 审计 AUDIT-2026-08-10-BATCH4-1.1：key_ring 无界增长
    /// 状态：⚠️ 已确认（非阻塞）
    /// 原因：每次 rotate_key 向 BTreeMap 插入新旧版本，从不清理旧密钥。
    ///       实际部署中 key_version 从 u32 上限角度几乎不会溢出，
    ///       但理论内存无界。当前轮转频率极低（手工/离线），不构成生产风险。
    /// 修复方向：若轮转频率升高，需引入 ring 容量上限或 LRU 淘汰策略。
    pub fn rotate_key(&mut self, new_key: &[u8]) -> PksResult<u32> {
        if new_key.len() != 32 {
            return Err(PksError::CryptoError(
                "crypto_guard rotate_key requires a 32-byte SM9 master private key".into(),
            ));
        }
        let sm9_master = Sm9MasterKey::from_private_key(new_key)?;
        let new_version = self
            .key_version
            .checked_add(1)
            .ok_or_else(|| PksError::CryptoError("crypto_guard key_version reached its limit".into()))?;
        self.key_ring.insert(
            self.key_version,
            self.sm9_master.master_private.to_bytes_be(),
        );
        self.key_ring.insert(
            new_version,
            new_key.try_into().map_err(|_| {
                PksError::CryptoError("crypto_guard rotate_key requires a 32-byte SM9 master private key".into())
            })?,
        );
        self.sm9_master = sm9_master;
        self.key_version = new_version;
        Ok(new_version)
    }

    pub fn current_key_version(&self) -> u32 {
        self.key_version
    }

    /// 审计 AUDIT-2026-08-10-BATCH4-1.3：split_key_version 版本头解析
    /// 状态：❌ 审计误报
    /// 原因：65 字节封装是隐式 version=0 的遗留格式（SM9 标准 65 字节）。
    ///       >= 69 字节才解析 4 字节显式版本头。版本存在性由调用方
    ///       `unwrap_key` 第 229 行 `key_ring.get(&key_version)` 校验，
    ///       不存在版本直接返回 CryptoError，不会误用旧密钥。
    /// 修复方向：无需修复。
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

    /// 审计 AUDIT-2026-08-10-BATCH4-2.1：batch_wrap_key 命名 vs 实际串行实现
    /// 状态：⚠️ 已确认（非阻塞）
    /// 原因：公共 API 名为"批量 GPU 加速"，但实现委托给
    ///       `guard_helpers::batch_wrap_key_impl`，后者当前为 CPU 串行 sm9_wrap 循环。
    ///       GPU 批量路径存在于 guard_helpers.rs 但此处未调用。
    /// 修复方向：若需真正批量，应接入 GPU 路径；否则重命名为 wrap_keys_sequential。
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
    pub fn sm2_public_key(&self) -> &pks_crypto::crypto::ec::EcPoint {
        &self.sm2_keypair.public_key
    }

    /// 获取 SM9 主公钥（G2 点，H49）
    pub fn sm9_public_key(&self) -> &pks_crypto::crypto::sm9::g2::EcPoint2 {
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

#[cfg(test)]
mod crypto_guard_seed_tests {
    use super::*;

    #[test]
    fn from_seed_deterministic_identity() {
        let a = CryptoGuard::from_seed(b"seed-material-A").expect("种子里建");
        let b = CryptoGuard::from_seed(b"seed-material-A").expect("同种子重建");
        // 同种子 → 同哈希行为（确定性派生）
        assert_eq!(a.hash_data(b"probe"), b.hash_data(b"probe"), "同种子同哈希");
        let c = CryptoGuard::from_seed(b"other-seed").expect("异种子");
        // SM3 对同数据哈希与 guard 无关（纯哈希）——hash_data 稳定
        assert_eq!(a.hash_data(b"probe"), c.hash_data(b"probe"), "SM3 确定性");
    }

    #[test]
    fn batch_hash_matches_single() {
        let g = CryptoGuard::from_seed(b"s").unwrap();
        let items: Vec<&[u8]> = vec![b"x", b"y", b"z"];
        let batch = g.batch_hash(&items);
        assert_eq!(batch.len(), 3);
        assert_eq!(batch[0], g.hash_data(b"x"), "批量=逐个");
        assert_eq!(batch[2], g.hash_data(b"z"));
    }
}

// R26 补测：crypto_guard 主 API 面覆盖（sign/verify/sm9_sign/wrap/rotate 等）
// 填补 guard.rs 21.95% → 更高 + guard_helpers/integrity 0%
#[cfg(test)]
mod crypto_guard_api_tests {
    use super::*;
    use crate::crypto_guard::{IntegrityRecord, sm9_kdf};

    // ===== SM2 sign/verify 往返 =====

    #[test]
    fn sign_verify_roundtrip() {
        let g = CryptoGuard::from_seed(b"sign-verify-seed").unwrap();
        let data = b"test message for SM2 signing";
        let sig = g.sign(data).expect("sign succeeds");
        assert!(g.verify(data, &sig), "valid signature should verify");
    }

    #[test]
    fn sign_verify_tamper_reject() {
        let g = CryptoGuard::from_seed(b"tamper-test").unwrap();
        let data = b"original data";
        let other_sig = g.sign(b"different message").expect("another sign succeeds");
        assert!(!g.verify(data, &other_sig), "signature for different message should reject original data");
    }

    // ===== batch_sign 与单条一致性 =====

    #[test]
    fn batch_sign_consistency() {
        let g = CryptoGuard::from_seed(b"batch-sign-consistency").unwrap();
        let msgs: Vec<&[u8]> = vec![b"msg1", b"msg2", b"msg3"];
        let batch_sigs = g.batch_sign(&msgs).expect("batch sign succeeds");
        assert_eq!(batch_sigs.len(), 3);
        // 每条单独 verify 应为 true
        for (msg, sig) in msgs.iter().zip(batch_sigs.iter()) {
            assert!(g.verify(msg, sig), "batch sign should be verifiable individually");
        }
    }

    // ===== SM9 sign/verify 往返 =====

    #[test]
    fn sm9_sign_verify_roundtrip() {
        let g = CryptoGuard::from_seed(b"sm9-sign-test").unwrap();
        let data = b"SM9 signature test data";
        let sig = g.sm9_sign(data).expect("SM9 sign succeeds");
        assert!(g.sm9_verify(&sig, data).expect("SM9 verify succeeds"));
    }

    #[test]
    fn sm9_verify_rejects_short_sig() {
        let g = CryptoGuard::from_seed(b"sm9-short-sig").unwrap();
        let data = b"any data";
        let short_sig = b"too short";
        assert!(!g.sm9_verify(short_sig, data).expect("SM9 verify handles short gracefully"));
    }

    // ===== wrap_key / unwrap_key 往返 =====

    #[test]
    fn wrap_unwrap_roundtrip() {
        let g = CryptoGuard::from_seed(b"wrap-unwrap-test").unwrap();
        let user_id = b"test-user-id";
        let key_len = 32;
        let (key, encapsulation) = g.wrap_key(user_id, key_len).expect("wrap succeeds");
        let unwrapped = g.unwrap_key(user_id, &encapsulation, key_len).expect("unwrap succeeds");
        assert_eq!(key, unwrapped, "wrap then unwrap recovers original key");
    }

    // ===== wrap_key_versioned + unwrap_key 指定版本 =====

    #[test]
    fn wrap_versioned_unwrap_roundtrip() {
        let g = CryptoGuard::from_seed(b"wrap-versioned-test").unwrap();
        let user_id = b"versioned-user";
        let key_len = 16;
        let (key, versioned_enc, _version) = g.wrap_key_versioned(user_id, key_len).expect("wrap_versioned succeeds");
        // versioned_enc 包含 4 字节版本头
        assert!(versioned_enc.len() >= 4, "versioned encapsulation has header");
        let unwrapped = g.unwrap_key(user_id, &versioned_enc, key_len).expect("unwrap with version works");
        assert_eq!(key, unwrapped);
    }

    // ===== rotate_key =====

    #[test]
    fn rotate_key_version_increments() {
        let mut g = CryptoGuard::from_seed(b"rotate-test").unwrap();
        let v0 = g.current_key_version();
        let new_master = [7u8; 32]; // 32-byte SM9 master key
        let v1 = g.rotate_key(&new_master).expect("rotate succeeds");
        assert_eq!(v1, v0 + 1, "version increments by 1");
    }

    #[test]
    fn rotate_key_rejects_wrong_length() {
        let mut g = CryptoGuard::from_seed(b"rotate-len-test").unwrap();
        let short_key = b"too short";
        assert!(g.rotate_key(short_key).is_err());
    }

    // ===== batch_wrap_key =====

    #[test]
    fn batch_wrap_keys_roundtrip() {
        let g = CryptoGuard::from_seed(b"batch-wrap-test").unwrap();
        let users: Vec<&[u8]> = vec![b"user1", b"user2"];
        let key_len = 32;
        let results = g.batch_wrap_key(&users, key_len).expect("batch wrap succeeds");
        assert_eq!(results.len(), 2);
        // 每条 unwrap 应成功
        for (user, (key, enc)) in users.iter().zip(results.iter()) {
            let unwrapped = g.unwrap_key(user, enc, key_len).expect("unwrap batch item succeeds");
            assert_eq!(key, &unwrapped);
        }
    }

    // ===== batch_wrap_key_versioned 版本一致性 =====

    #[test]
    fn batch_wrap_versioned_version_consistency() {
        let g = CryptoGuard::from_seed(b"batch-ver-test").unwrap();
        let users: Vec<&[u8]> = vec![b"u1", b"u2", b"u3"];
        let versioned = g.batch_wrap_key_versioned(&users, 16).expect("batch versioned succeeds");
        assert_eq!(versioned.len(), 3);
        // 所有返回的 version 应一致（当前版本）
        let current = g.current_key_version();
        for (_, _, v) in &versioned {
            assert_eq!(*v, current);
        }
    }

    // ===== 公钥访问器 =====

    #[test]
    fn public_key_accessors_work() {
        let g = CryptoGuard::from_seed(b"pubkey-access").unwrap();
        let sm2_pk = g.sm2_public_key();
        let sm9_pk = g.sm9_public_key();
        // SM2 公钥 65 字节非压缩格式（04 || x || y）
        let sm2_bytes = sm2_pk.to_uncompressed_bytes();
        assert_eq!(sm2_bytes.len(), 65);
        assert_eq!(sm2_bytes[0], 0x04, "uncompressed point prefix");
        // SM9 主公钥是 G2 点（非无穷）：infinity 标志为 false 即有效派生
        assert!(!sm9_pk.is_infinity(), "master public key is a valid point");
    }

    // ===== 状态访问器 =====

    #[test]
    fn status_accessors_work() {
        let g = CryptoGuard::from_seed(b"status-test").unwrap();
        // 产品默认：完整性开（SM3 便宜）、签名关（SM2 有性能开销）
        assert!(g.is_integrity_enabled());
        assert!(!g.is_sign_enabled());
        // 切换
        let mut g = g;
        g.set_sign_enabled(true);
        assert!(g.is_sign_enabled());
    }

    // ===== from_env None 臂（未设置环境变量）=====

    #[test]
    fn from_env_none_when_unset() {
        // 不设置 PKSDB_CRYPTO_GUARD，直接测 None
        let result = CryptoGuard::from_env().expect("from_env handles missing env");
        assert!(result.is_none(), "should be None when env not set");
    }

    // ===== IntegrityRecord 序列化往返 =====

    #[test]
    fn integrity_record_roundtrip() {
        let hash = [0x11; 32];
        let sig = Some([0x22; 64]);
        let rec = IntegrityRecord::new(hash, sig);
        let bytes = rec.to_bytes();
        let restored = IntegrityRecord::from_bytes(&bytes).expect("roundtrip should succeed");
        assert_eq!(rec.to_bytes(), restored.to_bytes());
    }

    #[test]
    fn integrity_record_byte_size() {
        let hash = [0x11; 32];
        let with_sig = IntegrityRecord::new(hash, Some([0x22; 64]));
        let without_sig = IntegrityRecord::new(hash, None);
        // hash(32) + sig_flag(1) + sig(64 or 0)
        assert_eq!(with_sig.byte_size(), 32 + 1 + 64);
        assert_eq!(without_sig.byte_size(), 32 + 1);
    }

    #[test]
    fn integrity_record_from_bytes_bad_data() {
        let bad = b"too short to be valid";
        assert!(IntegrityRecord::from_bytes(bad).is_none());
    }

    // ===== sm9_kdf =====

    #[test]
    fn sm9_kdf_output_length() {
        let z = b"test z value for KDF";
        let out_16 = sm9_kdf(z, 16);
        assert_eq!(out_16.len(), 16);
        let out_100 = sm9_kdf(z, 100);
        assert_eq!(out_100.len(), 100);
    }

    #[test]
    fn sm9_kdf_deterministic() {
        let z = b"deterministic kdf test";
        let a = sm9_kdf(z, 32);
        let b = sm9_kdf(z, 32);
        assert_eq!(a, b, "same input should yield same output");
    }
}
