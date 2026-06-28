//! SM2 公钥加密/解密及密钥交换
//!
//! 基于 GB/T 32918.4-2016 国家标准。
//!
//! 实现成熟度: [Full]

use super::super::big_int::U256;
use super::super::constant_time::{constant_time_eq, crypto_retry_backoff};
use super::super::ec::{EcPoint, Sm2Curve};
use super::super::field::Fp;
use super::super::rng;
use super::super::sm3::Sm3Hash;
use super::key::Sm2KeyPair;
use crate::error::PksResult;

/// SM2 公钥加密
pub fn sm2_encrypt(public_key: &EcPoint, plaintext: &[u8]) -> PksResult<Vec<u8>> {
    let curve = Sm2Curve::params();
    let g = curve.generator();

    // H48 修复：添加最大重试次数，防止 CSPRNG 故障时无限循环
    const MAX_RETRIES: usize = 100;
    for retry in 0..MAX_RETRIES {
        // S2.7: 重试添加指数退避，避免随机源异常时高频忙等
        crypto_retry_backoff(retry);

        // 生成随机数 k
        let mut k_bytes = [0u8; 32];
        rng::fill_random(&mut k_bytes)?;
        let k = U256::from_bytes_be(&k_bytes)?;
        if k.is_zero() || !k.lt(&curve.n) {
            continue;
        }

        // C1 = kG
        let c1 = curve.scalar_mul(&k, &g);

        // S = kP（共享点）
        let s = curve.scalar_mul(&k, public_key);

        // KDF(Sx || Sy, klen) 派生密钥
        let kdf_input = [s.x.v.to_bytes_be().to_vec(), s.y.v.to_bytes_be().to_vec()].concat();
        let key_bytes = super::super::kdf::kdf(&kdf_input, plaintext.len());

        // C2 = plaintext ⊕ key_bytes
        let c2: Vec<u8> = plaintext
            .iter()
            .zip(key_bytes.iter())
            .map(|(p, k)| p ^ k)
            .collect();

        // C3 = SM3(Sx || plaintext || Sy)
        let mut hasher = Sm3Hash::new();
        hasher.update(&s.x.v.to_bytes_be());
        hasher.update(plaintext);
        hasher.update(&s.y.v.to_bytes_be());
        let c3 = hasher.finalize();

        // 输出：C1(65字节) || C3(32字节) || C2
        let mut result = Vec::with_capacity(65 + 32 + c2.len());
        result.push(0x04);
        result.extend_from_slice(&c1.x.v.to_bytes_be());
        result.extend_from_slice(&c1.y.v.to_bytes_be());
        result.extend_from_slice(&c3);
        result.extend_from_slice(&c2);
        return Ok(result);
    }
    Err(crate::error::PksError::CryptoError(
        "SM2 加密随机数生成失败（超过最大重试次数）".into(),
    ))
}

/// SM2 私钥解密
pub fn sm2_decrypt(keypair: &Sm2KeyPair, ciphertext: &[u8]) -> PksResult<Vec<u8>> {
    if ciphertext.len() < 65 + 32 {
        return Err(crate::error::PksError::CryptoError(
            "SM2 密文长度不足（最小 97 字节）".into(),
        ));
    }
    if ciphertext[0] != 0x04 {
        return Err(crate::error::PksError::CryptoError(
            "SM2 密文格式错误：首字节应为 0x04".into(),
        ));
    }

    let curve = Sm2Curve::params();

    // 解析 C1
    let c1_x = U256::from_bytes_be(&ciphertext[1..33])?;
    let c1_y = U256::from_bytes_be(&ciphertext[33..65])?;
    let c1 = EcPoint::new(Fp::new(c1_x, curve.p), Fp::new(c1_y, curve.p));

    // S = d * C1
    let s = curve.scalar_mul(&keypair.private_key, &c1);

    // 解析 C3 和 C2
    let c3 = &ciphertext[65..97];
    let c2 = &ciphertext[97..];

    // KDF(Sx || Sy, klen)
    let kdf_input = [s.x.v.to_bytes_be().to_vec(), s.y.v.to_bytes_be().to_vec()].concat();
    let key_bytes = super::super::kdf::kdf(&kdf_input, c2.len());

    // 解密
    let plaintext: Vec<u8> = c2
        .iter()
        .zip(key_bytes.iter())
        .map(|(c, k)| c ^ k)
        .collect();

    // 验证 C3
    let mut hasher = Sm3Hash::new();
    hasher.update(&s.x.v.to_bytes_be());
    hasher.update(&plaintext);
    hasher.update(&s.y.v.to_bytes_be());
    let computed_c3 = hasher.finalize();

    // S2.2: C3 是 MAC 类哈希验证，必须使用常量时间比较防止时序侧信道
    if constant_time_eq(&computed_c3, c3) {
        Ok(plaintext)
    } else {
        Err(crate::error::PksError::CryptoError(
            "SM2 解密失败：C3 哈希验证不通过".into(),
        ))
    }
}

/// SM2 密钥交换（简化版 ECDH）
pub fn sm2_ecdh(keypair: &Sm2KeyPair, peer_public: &EcPoint) -> [u8; 32] {
    let curve = Sm2Curve::params();
    let shared = curve.scalar_mul(&keypair.private_key, peer_public);
    // 用 SM3 哈希共享点作为会话密钥
    let mut hasher = Sm3Hash::new();
    hasher.update(&shared.x.v.to_bytes_be());
    hasher.update(&shared.y.v.to_bytes_be());
    hasher.finalize()
}

/// GPU 批量签名验证（多公钥场景）
///
/// 多公钥场景 tP 无法批量（每个 P 不同），暂用 CPU rayon 并行。
/// 同公钥场景走 `Sm2KeyPair::batch_verify_same_pubkey`（含 GPU 路由）。
/// 后续可扩展：GPU 算 sG 批量 + CPU 算 tP + 点加。
#[cfg(feature = "gpu")]
pub fn gpu_batch_verify(
    public_keys: &[EcPoint],
    messages: &[&[u8]],
    signatures: &[super::sign::Sm2Signature],
) -> Vec<bool> {
    super::sign::Sm2Signature::batch_verify_signatures_cpu(public_keys, messages, signatures)
}
