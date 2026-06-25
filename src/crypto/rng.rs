//! 跨平台密码学安全随机数生成器（CSPRNG）
//!
//! 优先级：
//! 1. Windows: BCryptGenRandom（系统加密级随机源）
//! 2. Unix/Linux: /dev/urandom
//! 3. 均失败时返回错误（而非 panic）

use crate::error::{PksError, PksResult};

/// 填充密码学安全随机字节
pub fn fill_random(buf: &mut [u8]) -> PksResult<()> {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "bcrypt")]
        unsafe extern "system" {
            fn BCryptGenRandom(
                hAlgorithm: *mut core::ffi::c_void,
                pbBuffer: *mut u8,
                cbBuffer: u32,
                dwFlags: u32,
            ) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x00000002;
        let status = unsafe {
            BCryptGenRandom(
                core::ptr::null_mut(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status == 0 {
            return Ok(());
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            use std::io::Read;
            if f.read_exact(buf).is_ok() {
                return Ok(());
            }
        }
    }
    // 安全随机源不可用时返回错误，避免静默降级到不安全随机源
    Err(PksError::Internal(
        "fill_random: 安全随机源不可用 (Windows BCryptGenRandom 和 Linux /dev/urandom 均失败)。\
         密码学操作需要安全随机源，无法降级到伪随机数生成器。"
            .to_string(),
    ))
}

/// 生成指定长度的随机字节向量
pub fn random_bytes(len: usize) -> PksResult<Vec<u8>> {
    let mut buf = vec![0u8; len];
    fill_random(&mut buf)?;
    Ok(buf)
}
