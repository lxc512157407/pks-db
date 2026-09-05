//! Provider 通用工具
//!
//! 负责环境变量密钥解析、nonce 生成和 SM4-GCM 加解密，避免各实现重复。
//! 同时提供 EncryptedBlob 封装/校验与 SM2 验签的共享实现，
//! 供 InternalProvider / GmCryptoProvider 复用（铁律 22：消除双 provider 重复）。

#[cfg(feature = "crypto-gm")]
use crate::crypto_guard::CryptoGuard;
#[cfg(feature = "crypto-gm")]
use pks_common::error::{PksError, PksResult};
#[cfg(feature = "crypto-gm")]
use super::types::{EncryptedBlob, ENC_SM4_GCM};

/// SM4 密钥大小（128-bit）
#[allow(dead_code)]
pub const SM4_KEY_SIZE: usize = 16;

/// GCM nonce 大小（96-bit，标准推荐）
#[allow(dead_code)]
pub const SM4_NONCE_SIZE: usize = 12;

/// GCM 认证标签大小（128-bit）
#[allow(dead_code)]
pub const SM4_TAG_SIZE: usize = 16;

/// 加密开销 = nonce + tag
#[allow(dead_code)]
pub const SM4_OVERHEAD: usize = SM4_NONCE_SIZE + SM4_TAG_SIZE;

/// 从环境变量 `PKSDB_SM4_KEY` 读取 16 字节 SM4 key。
#[allow(dead_code)]
pub fn load_sm4_key_from_env() -> Option<[u8; SM4_KEY_SIZE]> {
    let key_hex = std::env::var("PKSDB_SM4_KEY").ok()?;
    if key_hex.len() != 32 {
        return None;
    }
    decode_hex_16(&key_hex)
}

/// 生成 12 字节 GCM nonce。
/// A-81 S-1 fix: 返回 PksResult 传播 OS 随机源失败，不再 panic。
#[cfg(feature = "crypto-gm")]
pub fn generate_nonce() -> PksResult<[u8; SM4_NONCE_SIZE]> {
    let mut nonce = [0u8; SM4_NONCE_SIZE];
    fill_random(&mut nonce)?;
    Ok(nonce)
}

/// SM4-GCM 加密，返回 nonce + ciphertext + tag。
/// A-81 S-1 fix: generate_nonce 返回 PksResult，通过 ? 传播 OS 随机源错误。
#[cfg(feature = "crypto-gm")]
pub fn sm4_gcm_encrypt(key: &[u8; 16], plaintext: &[u8], aad: &[u8]) -> PksResult<Vec<u8>> {
    use pks_crypto::crypto::sm4::gcm;
    let nonce = generate_nonce()?;
    let (ciphertext, tag) = gcm::sm4_gcm_encrypt(key, &nonce, aad, plaintext)
        .ok_or_else(|| PksError::StorageError("SM4-GCM plaintext exceeds length limit".into()))?;
    let mut out = Vec::with_capacity(SM4_NONCE_SIZE + ciphertext.len() + tag.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ciphertext);
    out.extend_from_slice(&tag);
    Ok(out)
}

/// SM4-GCM 解密，输入为 nonce + ciphertext + tag。
#[cfg(feature = "crypto-gm")]
pub fn sm4_gcm_decrypt(key: &[u8; 16], aad: &[u8], data: &[u8]) -> PksResult<Vec<u8>> {
    use pks_crypto::crypto::sm4::gcm;
    if data.len() < SM4_OVERHEAD {
        return Err(PksError::StorageError("SM4-GCM ciphertext too short".into()));
    }
    let nonce = &data[..SM4_NONCE_SIZE];
    let tag_start = data.len() - SM4_TAG_SIZE;
    let ciphertext = &data[SM4_NONCE_SIZE..tag_start];
    let tag: &[u8; SM4_TAG_SIZE] = data[tag_start..]
        .try_into()
        .map_err(|_| PksError::StorageError("SM4-GCM tag length incorrect".into()))?;
    gcm::sm4_gcm_decrypt(key, nonce, aad, ciphertext, tag)
        .ok_or_else(|| PksError::StorageError("SM4-GCM decryption or authentication failed".into()))
}

/// SM4-GCM 加密并封装为 EncryptedBlob（共享实现，消除双 provider 重复）。
///
/// 两个 Provider 的 `sm4_gcm_encrypt` / `sm4_gcm_encrypt_with_key` 统一委托此处，
/// 保证算法标识、blob 构造逻辑只有一份实现。
#[cfg(feature = "crypto-gm")]
pub fn sm4_gcm_encrypt_blob(
    key: &[u8; 16],
    plaintext: &[u8],
    aad: &[u8],
) -> PksResult<EncryptedBlob> {
    Ok(EncryptedBlob {
        alg: ENC_SM4_GCM,
        ciphertext: sm4_gcm_encrypt(key, plaintext, aad)?,
    })
}

/// 校验算法标识并解密 EncryptedBlob（共享实现，消除双 provider 重复）。
///
/// 两个 Provider 的 `sm4_gcm_decrypt` / `sm4_gcm_decrypt_with_key` 统一委托此处，
/// 算法不匹配时返回统一错误，避免各 Provider 各写一份分支。
#[cfg(feature = "crypto-gm")]
pub fn sm4_gcm_decrypt_blob(
    key: &[u8; 16],
    blob: &EncryptedBlob,
    aad: &[u8],
) -> PksResult<Vec<u8>> {
    if blob.alg != ENC_SM4_GCM {
        return Err(PksError::StorageError("unsupported encryption algorithm".into()));
    }
    sm4_gcm_decrypt(key, aad, &blob.ciphertext)
}

/// SM2 签名校验（共享实现，消除双 provider 重复）。
///
/// 签名长度不为 64 字节时直接判定为验签失败（不当作错误），
/// 其余解析失败按错误向上传播。
#[cfg(feature = "crypto-gm")]
pub fn verify_sm2_signature(guard: &CryptoGuard, data: &[u8], sig: &[u8]) -> PksResult<bool> {
    use pks_crypto::crypto::sm2::Sm2Signature;
    if sig.len() != 64 {
        return Ok(false);
    }
    let mut sig_bytes = [0u8; 64];
    sig_bytes.copy_from_slice(sig);
    let signature = Sm2Signature::from_bytes(&sig_bytes)?;
    Ok(guard.verify(data, &signature))
}

/// 判断是否已加密（检查 tag bit 7）
#[inline]
pub fn is_encrypted(tag: u8) -> bool {
    tag & 0x80 != 0
}

/// 设置加密标记
#[inline]
pub fn set_encrypted_tag(tag: u8) -> u8 {
    tag | 0x80
}

/// 清除加密标记
#[inline]
pub fn clear_encrypted_tag(tag: u8) -> u8 {
    tag & 0x7F
}

#[allow(dead_code)] // load_sm4_key_from_env（cfg 门内）的解析内核
fn decode_hex_16(hex: &str) -> Option<[u8; SM4_KEY_SIZE]> {
    let mut out = [0u8; SM4_KEY_SIZE];
    for i in 0..SM4_KEY_SIZE {
        out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// A-81 S-1 fix: OS 随机源失败时传播错误而非 panic，
/// 由上层调用者决定安全策略（调用方应拒绝继续加密操作）。
#[cfg(feature = "crypto-gm")]
fn fill_random(buf: &mut [u8]) -> PksResult<()> {
    fill_os_random(buf)
        .map_err(|_| PksError::Internal("OS randomness source unavailable; cannot generate secure nonce".into()))
}

#[cfg(all(target_os = "windows", feature = "crypto-gm"))]
fn fill_os_random(buf: &mut [u8]) -> Result<(), ()> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(h: *mut std::ffi::c_void, p: *mut u8, n: u32, f: u32) -> i32;
    }
    let status =
        unsafe { BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, 2) };
    if status == 0 { Ok(()) } else { Err(()) }
}

#[cfg(all(not(target_os = "windows"), feature = "crypto-gm"))]
fn fill_os_random(buf: &mut [u8]) -> Result<(), ()> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(buf))
        .map_err(|_| ())
}
