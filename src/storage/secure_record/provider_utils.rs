//! Provider 通用工具
//!
//! 负责环境变量密钥解析、nonce 生成和 SM4-GCM 加解密，避免各实现重复。

use crate::error::{PksError, PksResult};
use gmcrypto_core::sm4::mode_gcm;

/// SM4 密钥大小（128-bit）
pub const SM4_KEY_SIZE: usize = 16;

/// GCM nonce 大小（96-bit，标准推荐）
pub const SM4_NONCE_SIZE: usize = 12;

/// GCM 认证标签大小（128-bit）
pub const SM4_TAG_SIZE: usize = 16;

/// 加密开销 = nonce + tag
pub const SM4_OVERHEAD: usize = SM4_NONCE_SIZE + SM4_TAG_SIZE;

/// 从环境变量 `PKSDB_SM4_KEY` 读取 16 字节 SM4 key。
pub fn load_sm4_key_from_env() -> Option<[u8; SM4_KEY_SIZE]> {
    let key_hex = std::env::var("PKSDB_SM4_KEY").ok()?;
    if key_hex.len() != 32 {
        return None;
    }
    decode_hex_16(&key_hex)
}

/// 生成 12 字节 GCM nonce。
pub fn generate_nonce() -> [u8; SM4_NONCE_SIZE] {
    let mut nonce = [0u8; SM4_NONCE_SIZE];
    fill_random(&mut nonce);
    nonce
}

/// SM4-GCM 加密，返回 nonce + ciphertext + tag。
pub fn sm4_gcm_encrypt(key: &[u8; 16], plaintext: &[u8], aad: &[u8]) -> PksResult<Vec<u8>> {
    let nonce = generate_nonce();
    let (ciphertext, tag) = mode_gcm::encrypt(key, &nonce, aad, plaintext)
        .ok_or_else(|| PksError::StorageError("SM4-GCM 明文超过长度上限".into()))?;
    let mut out = Vec::with_capacity(SM4_NONCE_SIZE + ciphertext.len() + tag.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ciphertext);
    out.extend_from_slice(&tag);
    Ok(out)
}

/// SM4-GCM 解密，输入为 nonce + ciphertext + tag。
pub fn sm4_gcm_decrypt(key: &[u8; 16], aad: &[u8], data: &[u8]) -> PksResult<Vec<u8>> {
    if data.len() < SM4_OVERHEAD {
        return Err(PksError::StorageError("SM4-GCM 密文长度不足".into()));
    }
    let nonce = &data[..SM4_NONCE_SIZE];
    let tag_start = data.len() - SM4_TAG_SIZE;
    let ciphertext = &data[SM4_NONCE_SIZE..tag_start];
    let tag: &[u8; SM4_TAG_SIZE] = data[tag_start..]
        .try_into()
        .map_err(|_| PksError::StorageError("SM4-GCM tag 长度错误".into()))?;
    mode_gcm::decrypt(key, nonce, aad, ciphertext, tag)
        .ok_or_else(|| PksError::StorageError("SM4-GCM 解密或认证失败".into()))
}

/// 判断是否已加密（检查 tag bit 7）
#[inline]
#[allow(dead_code)] // 公共 API，供外部调用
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

fn decode_hex_16(hex: &str) -> Option<[u8; SM4_KEY_SIZE]> {
    let mut out = [0u8; SM4_KEY_SIZE];
    for i in 0..SM4_KEY_SIZE {
        out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn fill_random(buf: &mut [u8]) {
    if fill_os_random(buf).is_err() {
        fill_time_fallback(buf);
    }
}

#[cfg(target_os = "windows")]
fn fill_os_random(buf: &mut [u8]) -> Result<(), ()> {
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(h: *mut std::ffi::c_void, p: *mut u8, n: u32, f: u32) -> i32;
    }
    let status =
        unsafe { BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, 2) };
    if status == 0 {
        Ok(())
    } else {
        Err(())
    }
}

#[cfg(not(target_os = "windows"))]
fn fill_os_random(buf: &mut [u8]) -> Result<(), ()> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(buf))
        .map_err(|_| ())
}

fn fill_time_fallback(buf: &mut [u8]) {
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    for b in buf {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        *b = seed as u8;
    }
}
