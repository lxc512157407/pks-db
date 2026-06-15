//! Provider 通用工具
//!
//! 负责环境变量密钥解析和 nonce 生成，避免各实现重复。

use crate::storage::sm4_encrypt::{SM4_KEY_SIZE, SM4_NONCE_SIZE};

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
