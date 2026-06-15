//! SM2 公钥加密/解密及密钥交换
//!
//! 基于 GB/T 32918.4-2016 国家标准。

use super::super::big_int::U256;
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

    loop {
        // 生成随机数 k
        let mut k_bytes = [0u8; 32];
        rng::fill_random(&mut k_bytes)?;
        let k = U256::from_bytes_be(&k_bytes);
        if k.is_zero() || !k.lt(&curve.n) {
            continue;
        }

        // C1 = kG
        let c1 = curve.scalar_mul(&k, &g);

        // S = kP（共享点）
        let s = curve.scalar_mul(&k, public_key);

        // KDF(Sx || Sy, klen) 派生密钥
        let kdf_input = [s.x.v.to_bytes_be().to_vec(), s.y.v.to_bytes_be().to_vec()].concat();
        let key_bytes = kdf(&kdf_input, plaintext.len());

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
}

/// SM2 私钥解密
pub fn sm2_decrypt(keypair: &Sm2KeyPair, ciphertext: &[u8]) -> Option<Vec<u8>> {
    if ciphertext.len() < 65 + 32 {
        return None;
    }
    if ciphertext[0] != 0x04 {
        return None;
    }

    let curve = Sm2Curve::params();

    // 解析 C1
    let c1_x = U256::from_bytes_be(&ciphertext[1..33]);
    let c1_y = U256::from_bytes_be(&ciphertext[33..65]);
    let c1 = EcPoint::new(Fp::new(c1_x, curve.p), Fp::new(c1_y, curve.p));

    // S = d * C1
    let s = curve.scalar_mul(&keypair.private_key, &c1);

    // 解析 C3 和 C2
    let c3 = &ciphertext[65..97];
    let c2 = &ciphertext[97..];

    // KDF(Sx || Sy, klen)
    let kdf_input = [s.x.v.to_bytes_be().to_vec(), s.y.v.to_bytes_be().to_vec()].concat();
    let key_bytes = kdf(&kdf_input, c2.len());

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

    if computed_c3.as_slice() == c3 {
        Some(plaintext)
    } else {
        None
    }
}

/// KDF（密钥派生函数，基于 SM3）
fn kdf(z: &[u8], klen: usize) -> Vec<u8> {
    let mut output = Vec::with_capacity(klen);
    let mut ct: u32 = 1;
    while output.len() < klen {
        let mut hasher = Sm3Hash::new();
        hasher.update(z);
        hasher.update(&ct.to_be_bytes());
        let hash = hasher.finalize();
        let take = (klen - output.len()).min(32);
        output.extend_from_slice(&hash[..take]);
        ct += 1;
    }
    output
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

/// GPU 批量签名验证（stub）
#[cfg(feature = "gpu")]
pub fn gpu_batch_verify(
    public_keys: &[EcPoint],
    messages: &[&[u8]],
    signatures: &[super::sign::Sm2Signature],
) -> Vec<bool> {
    public_keys
        .iter()
        .zip(messages.iter())
        .zip(signatures.iter())
        .map(|((pk, msg), sig)| super::sign::Sm2Signature::verify(pk, msg, sig))
        .collect()
}
