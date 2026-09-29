//! SM2 公钥加密/解密及密钥交换
//!
//! 基于 GB/T 32918.4-2016 国家标准。
//!
//! 实现成熟度: [Full]

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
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

        // C1 = kG（k 是秘密 nonce，固定基 G，走常量时间 8-bit comb 表，CRYPTO-001 修复）
        let c1 = curve.scalar_mul_g_8bit_ct(&k);

        // S = kP（k 是秘密 nonce，变基点 P，走常量时间 Montgomery ladder，CRYPTO-001 修复）
        let s = curve.scalar_mul_ct(&k, public_key);

        // KDF(Sx || Sy, klen) 派生密钥
        let kdf_input = [s.x.v.to_bytes_be().to_vec(), s.y.v.to_bytes_be().to_vec()].concat();
        let key_bytes = super::super::kdf::kdf(&kdf_input, plaintext.len())?;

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
        pks_common::i18n::msg("SM2 encryption random generation failed (max retries exceeded)", &[]),
    ))
}

/// SM2 私钥解密
pub fn sm2_decrypt(keypair: &Sm2KeyPair, ciphertext: &[u8]) -> PksResult<Vec<u8>> {
    if ciphertext.len() < 65 + 32 {
        return Err(crate::error::PksError::CryptoError(
            pks_common::i18n::msg("SM2 ciphertext too short (minimum 97 bytes)", &[]),
        ));
    }
    if ciphertext[0] != 0x04 {
        return Err(crate::error::PksError::CryptoError(
            pks_common::i18n::msg("SM2 ciphertext malformed: first byte must be 0x04", &[]),
        ));
    }

    let curve = Sm2Curve::params();

    // 解析 C1
    let c1_x = U256::from_bytes_be(&ciphertext[1..33])?;
    let c1_y = U256::from_bytes_be(&ciphertext[33..65])?;
    let c1 = EcPoint::new(Fp::new(c1_x, curve.p), Fp::new(c1_y, curve.p));

    // 🔴-1 修复（09-crypto 审计）：解密前必须验证 C1 是 SM2 曲线上的有效非无穷远点。
    //
    // 危害链（修复前）：攻击者构造 C1 位于另一条曲线的小阶子群上，受害者用秘密
    // 私钥 d 对 C1 做 scalar_mul → S = d·C1（在错误曲线上运算），C3 MAC 的成功/失败
    // 成为预言机信号，多次重复后经 CRT 恢复 d mod 各小阶 → 完整私钥泄露
    // （经典 ECIES/SM2 invalid-curve 攻击，GM/T 标准明确要求 C1 必须验证）。
    //
    // 反证尝试（均失败）：
    //  - scalar_mul_ct 内部检查点有效性？❌ Montgomery ladder 对任意输入点运算，不做点验证。
    //  - C3 MAC 会拒绝错误结果？⚠️ MAC 成功/失败本身即预言机信号，攻击者无需解密成功。
    //  - U256 运算在曲线外点会 panic？❌ 不会 panic，任意坐标都产生某个 S 值。
    // 故必须在 scalar_mul 前显式补门。is_on_curve 对无穷远点返回 true（见 ec.rs:281），
    // 故需额外显式拒绝无穷远点（双重检查）。
    if c1.is_infinity() || !curve.is_on_curve(&c1) {
        return Err(crate::error::PksError::CryptoError(
            pks_common::i18n::msg("SM2 decryption failed: C1 is not a valid curve point (invalid-curve defense)", &[]),
        ));
    }

    // S = d * C1（d 是秘密长期私钥，走常量时间 Montgomery ladder，CRYPTO-001 修复）
    let s = curve.scalar_mul_ct(&keypair.private_key, &c1);

    // 解析 C3 和 C2
    let c3 = &ciphertext[65..97];
    let c2 = &ciphertext[97..];

    // KDF(Sx || Sy, klen)
    let kdf_input = [s.x.v.to_bytes_be().to_vec(), s.y.v.to_bytes_be().to_vec()].concat();
    let key_bytes = super::super::kdf::kdf(&kdf_input, c2.len())?;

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
            pks_common::i18n::msg("SM2 decryption failed: C3 hash verification failed", &[]),
        ))
    }
}

/// SM2 密钥交换（简化版 ECDH）
///
/// 🔴 invalid-curve 防御（codeview 2026-09-27 P1-X5，与 [`sm2_decrypt`] 的 🔴-1
/// 修复同源）：`peer_public` 可能位于另一条曲线的小阶子群上——对长期私钥做错误
/// 曲线标量乘后，共享密钥派生结果的成败即预言机信号，攻击者可经 CRT 迭代恢复
/// 私钥（`scalar_mul_ct` 的 Montgomery ladder 对任意输入点运算、不做点验证，
/// 常数时间只防时序、不防数学上的小阶子群约束缺失）。与解密路径一致：
/// `is_on_curve` 对无穷远点返回 true（见 ec.rs:281），需双重检查。
pub fn sm2_ecdh(keypair: &Sm2KeyPair, peer_public: &EcPoint) -> PksResult<[u8; 32]> {
    let curve = Sm2Curve::params();
    if peer_public.is_infinity() || !curve.is_on_curve(peer_public) {
        return Err(crate::error::PksError::CryptoError(
            pks_common::i18n::msg("SM2 ECDH failed: peer public key is not a valid curve point (invalid-curve defense)", &[]),
        ));
    }
    // d 是秘密长期私钥，走常量时间 Montgomery ladder，CRYPTO-001 修复
    let shared = curve.scalar_mul_ct(&keypair.private_key, peer_public);
    // 用 SM3 哈希共享点作为会话密钥
    let mut hasher = Sm3Hash::new();
    hasher.update(&shared.x.v.to_bytes_be());
    hasher.update(&shared.y.v.to_bytes_be());
    Ok(hasher.finalize())
}
