/// 国密加密守卫层 — SM2/SM3/SM9 全链路集成
///
/// 功能：
/// - SM3: 数据完整性校验（每行写入时计算哈希，读取时验证）
/// - SM2: 数据签名/验签（批量数据签名，防篡改）
/// - SM9: 标识加密（基于用户 ID 的密钥封装）
///
/// 设计原则：
/// - 透明集成，上层无需感知
/// - 可选启用（环境变量 PKSDB_CRYPTO_GUARD=1）
/// - 性能优先：SM3 哈希 < 1µs/行，不影响写入吞吐

use crate::crypto::sm2::{Sm2KeyPair, Sm2Signature};
use crate::crypto::sm3::Sm3Hash;
use crate::crypto::sm9::Sm9MasterKey;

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
    pub fn new() -> Self {
        Self {
            sm2_keypair: Sm2KeyPair::generate(),
            sm9_master: Sm9MasterKey::generate(),
            integrity_enabled: true,
            sign_enabled: false,
        }
    }

    /// 从环境变量创建（PKSDB_CRYPTO_GUARD=1 启用）
    pub fn from_env() -> Option<Self> {
        if std::env::var("PKSDB_CRYPTO_GUARD").ok().as_deref() == Some("1") {
            Some(Self::new())
        } else {
            None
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
    pub fn sign(&self, data: &[u8]) -> Sm2Signature {
        Sm2Signature::sign(&self.sm2_keypair, data)
    }

    /// SM2 验签
    pub fn verify(&self, data: &[u8], sig: &Sm2Signature) -> bool {
        Sm2Signature::verify(&self.sm2_keypair.public_key, data, sig)
    }

    /// 批量 SM2 签名（GPU 加速标量乘法）
    ///
    /// 对 N 条数据同时签名，核心标量乘法 kG 使用 GPU 并行计算
    pub fn batch_sign(&self, messages: &[&[u8]]) -> Vec<Sm2Signature> {
        use crate::crypto::big_int::U256;
        use crate::crypto::ec::Sm2Curve;
        use crate::crypto::rng;
        use crate::crypto::sm2::compute_za;
        use crate::storage::gpu;

        let curve = Sm2Curve::params();
        let default_id = b"1234567890ABCDEF";

        // 使用正确的 ZA 计算
        let za = compute_za(&self.sm2_keypair.public_key, default_id);

        let e_values: Vec<U256> = messages.iter().map(|msg| {
            let mut hasher = Sm3Hash::new();
            hasher.update(&za);
            hasher.update(msg);
            let e_hash = hasher.finalize();
            U256::from_bytes_be(&e_hash)
        }).collect();

        // 为每个签名生成随机 k，并收集用于 GPU 批量计算
        let n = messages.len();
        let mut k_values = Vec::with_capacity(n);
        let mut k_u32_scalars = Vec::with_capacity(n * 8);
        let mut valid = vec![true; n];

        for _i in 0..n {
            let mut k_bytes = [0u8; 32];
            loop {
                rng::fill_random(&mut k_bytes);
                let k = U256::from_bytes_be(&k_bytes);
                if !k.is_zero() && k.lt(&curve.n) {
                    let mut k_u32 = [0u32; 8];
                    k.to_u32_slice(&mut k_u32);
                    k_u32_scalars.extend_from_slice(&k_u32);
                    k_values.push(k);
                    break;
                }
            }
        }

        // GPU 批量标量乘法：kG
        let g_u32_x = {
            let mut buf = [0u32; 8];
            curve.gx.to_u32_slice(&mut buf);
            buf
        };
        let g_u32_y = {
            let mut buf = [0u32; 8];
            curve.gy.to_u32_slice(&mut buf);
            buf
        };
        let mul_result = gpu::batch_sm2_scalar_mul(&k_u32_scalars, &g_u32_x, &g_u32_y);

        // 从 GPU 结果组装签名
        let mut signatures = Vec::with_capacity(n);
        for i in 0..n {
            if valid[i] && mul_result.result_inf[i] == 0 {
                let x1 = U256::from_u32_slice(&mul_result.result_x[i * 8..(i + 1) * 8]);
                let e = &e_values[i];
                let r = e.add_mod(&x1, &curve.n);
                if r.is_zero() { valid[i] = false; continue; }

                let r_plus_d = r.add_mod(&self.sm2_keypair.private_key, &curve.n);
                if r_plus_d.is_zero() { valid[i] = false; continue; }

                let one_plus_d = U256::ONE.add_mod(&self.sm2_keypair.private_key, &curve.n);
                let one_plus_d_inv = one_plus_d.inv_mod(&curve.n);
                let r_times_d = r.mul_mod(&self.sm2_keypair.private_key, &curve.n);
                let k_minus_rd = k_values[i].sub_mod(&r_times_d, &curve.n);
                let s = one_plus_d_inv.mul_mod(&k_minus_rd, &curve.n);
                if s.is_zero() { valid[i] = false; continue; }

                signatures.push(Sm2Signature { r, s });
            }
        }

        // 对失败的用 CPU 回退
        for i in 0..n {
            if !valid[i] {
                signatures.push(Sm2Signature::sign(&self.sm2_keypair, messages[i]));
            }
        }

        signatures
    }

    /// SM9 生成用户密钥
    pub fn generate_user_key(&self, user_id: &[u8]) -> crate::crypto::sm9::Sm9UserKey {
        self.sm9_master.generate_user_key(user_id)
    }

    /// SM9 密钥封装（基于用户 ID 加密数据密钥）
    pub fn wrap_key(&self, user_id: &[u8], key_length: usize) -> (Vec<u8>, Vec<u8>) {
        crate::crypto::sm9::sm9_wrap(&self.sm9_master.master_public, user_id, key_length)
    }

    /// 获取 SM2 公钥（用于外部验证）
    pub fn sm2_public_key(&self) -> &crate::crypto::ec::EcPoint {
        &self.sm2_keypair.public_key
    }

    /// 获取 SM9 主公钥
    pub fn sm9_public_key(&self) -> &crate::crypto::ec::EcPoint {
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

/// 数据完整性记录（附加在每行数据后面）
#[derive(Debug, Clone)]
pub struct IntegrityRecord {
    /// SM3 哈希（32 字节）
    pub hash: [u8; SM3_HASH_SIZE],
    /// 可选 SM2 签名（64 字节）
    pub signature: Option<[u8; SM2_SIG_SIZE]>,
}

impl IntegrityRecord {
    /// 创建完整性记录
    pub fn new(hash: [u8; SM3_HASH_SIZE], signature: Option<[u8; SM2_SIG_SIZE]>) -> Self {
        Self { hash, signature }
    }

    /// 序列化为字节
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(SM3_HASH_SIZE + SM2_SIG_SIZE + 1);
        buf.extend_from_slice(&self.hash);
        if let Some(sig) = &self.signature {
            buf.push(1); // 有签名
            buf.extend_from_slice(sig);
        } else {
            buf.push(0); // 无签名
        }
        buf
    }

    /// 从字节反序列化
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < SM3_HASH_SIZE + 1 {
            return None;
        }
        let hash: [u8; SM3_HASH_SIZE] = data[..SM3_HASH_SIZE].try_into().ok()?;
        let has_sig = data[SM3_HASH_SIZE] != 0;
        let signature = if has_sig {
            if data.len() < SM3_HASH_SIZE + 1 + SM2_SIG_SIZE {
                return None;
            }
            let sig: [u8; SM2_SIG_SIZE] = data[SM3_HASH_SIZE + 1..SM3_HASH_SIZE + 1 + SM2_SIG_SIZE]
                .try_into()
                .ok()?;
            Some(sig)
        } else {
            None
        };
        Some(Self { hash, signature })
    }

    /// 总字节大小
    pub fn byte_size(&self) -> usize {
        SM3_HASH_SIZE + 1 + if self.signature.is_some() { SM2_SIG_SIZE } else { 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sm3_hash() {
        let guard = CryptoGuard::new();
        let data = b"Hello, PKS-DB!";
        let hash = guard.hash_data(data);
        assert_eq!(hash.len(), SM3_HASH_SIZE);
        // 相同数据产生相同哈希
        assert_eq!(hash, guard.hash_data(data));
        // 不同数据产生不同哈希
        assert_ne!(hash, guard.hash_data(b"Different data"));
    }

    #[test]
    fn test_sm2_sign_verify() {
        let guard = CryptoGuard::new();
        let data = b"Important data to sign";
        let sig = guard.sign(data);
        assert!(guard.verify(data, &sig));
        // 篡改数据后验签失败
        assert!(!guard.verify(b"Tampered data", &sig));
    }

    #[test]
    fn test_sm9_user_key() {
        let guard = CryptoGuard::new();
        let user_id = b"user@example.com";
        let _user_key = guard.generate_user_key(user_id);
        // 生成用户密钥成功（不崩溃即可）
    }

    #[test]
    fn test_integrity_record() {
        let guard = CryptoGuard::new();
        let data = b"Test data for integrity";
        let hash = guard.hash_data(data);
        let sig = guard.sign(data);

        // 带签名的记录
        let record = IntegrityRecord::new(hash, Some(sig.to_bytes()));
        let bytes = record.to_bytes();
        let decoded = IntegrityRecord::from_bytes(&bytes).unwrap();
        assert_eq!(decoded.hash, hash);
        assert!(decoded.signature.is_some());

        // 不带签名的记录
        let record = IntegrityRecord::new(hash, None);
        let bytes = record.to_bytes();
        let decoded = IntegrityRecord::from_bytes(&bytes).unwrap();
        assert_eq!(decoded.hash, hash);
        assert!(decoded.signature.is_none());
    }

    #[test]
    fn test_batch_hash() {
        let guard = CryptoGuard::new();
        let data: Vec<&[u8]> = vec![b"row1", b"row2", b"row3"];
        let hashes = guard.batch_hash(&data);
        assert_eq!(hashes.len(), 3);
        // 每个哈希都不同
        assert_ne!(hashes[0], hashes[1]);
        assert_ne!(hashes[1], hashes[2]);
    }

    #[test]
    fn test_batch_sign() {
        let guard = CryptoGuard::new();
        let messages: Vec<&[u8]> = vec![b"msg1", b"msg2", b"msg3"];
        let sigs = guard.batch_sign(&messages);
        assert_eq!(sigs.len(), 3);
        // 每个签名都能通过验签
        for (i, sig) in sigs.iter().enumerate() {
            assert!(guard.verify(messages[i], sig), "batch_sign signature {} failed verification", i);
        }
        // 不同消息产生不同签名
        assert_ne!(sigs[0].r, sigs[1].r);
    }
}
