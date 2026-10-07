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
        // SAFETY: 声明 Windows 系统库 `bcrypt` 中 `BCryptGenRandom` 的 FFI 签名，采用稳定且
        // 向后兼容的 `system` ABI。函数签名（参数类型/调用约定）与 Windows SDK 一致；此处仅
        // 声明、不调用，实际调用点的指针/长度不变量在使用处另行保证。
        unsafe extern "system" {
            fn BCryptGenRandom(
                hAlgorithm: *mut core::ffi::c_void,
                pbBuffer: *mut u8,
                cbBuffer: u32,
                dwFlags: u32,
            ) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x00000002;
        // SAFETY: `BCryptGenRandom` 是 Windows 稳定的系统加密 API，使用 `system` ABI。
        // `pbBuffer` 指向 `buf` 的有效可变切片，`cbBuffer = buf.len()` 与切片长度完全一致，
        // 该函数恰好写入 cbBuffer 字节，不会越界；`hAlgorithm` 传 null 配合
        // BCRYPT_USE_SYSTEM_PREFERRED_RNG 标志是合法用法；`buf` 借用存活于本次调用期间，无悬垂指针。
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
    // 🟠-3 修复（批次 04 crypto 审计）：安全随机源不可用时返回错误，避免静默降级。
    //
    // 原错误消息在 Windows 上声称 "BCryptGenRandom 和 /dev/urandom 均失败"，
    // 但 Windows 编译路径（#[cfg(target_os="windows")]）根本不尝试 /dev/urandom
    // （Linux 路径在 #[cfg(not(...))] 中，不参与 Windows 编译）。消息误导排查方向。
    // 修复：按平台给出准确的失败源，帮助运维定位真实故障。
    #[cfg(target_os = "windows")]
    {
        Err(PksError::Internal(pks_common::i18n::msg(
            "fill_random: Windows system random source BCryptGenRandom failed. \
             Cryptographic operations require a secure random source; \
             no fallback to a pseudo-random generator.",
            &[],
        )))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err(PksError::Internal(pks_common::i18n::msg(
            "fill_random: Unix system random source /dev/urandom read failed. \
             Cryptographic operations require a secure random source; \
             no fallback to a pseudo-random generator.",
            &[],
        )))
    }
}

/// 生成指定长度的随机字节向量
pub fn random_bytes(len: usize) -> PksResult<Vec<u8>> {
    let mut buf = vec![0u8; len];
    fill_random(&mut buf)?;
    Ok(buf)
}
