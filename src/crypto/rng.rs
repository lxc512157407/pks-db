/// 跨平台密码学安全随机数生成器（CSPRNG）
///
/// 优先级：
/// 1. Windows: BCryptGenRandom（系统加密级随机源）
/// 2. Unix/Linux: /dev/urandom
/// 3. Fallback: 时间 + 原子计数器（仅应急）

/// 填充密码学安全随机字节
pub fn fill_random(buf: &mut [u8]) {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "bcrypt")]
        extern "system" {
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
            return;
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            use std::io::Read;
            let _ = f.read_exact(buf);
            return;
        }
    }
    // 应急 fallback — 安全随机源不可用，密码学操作无法安全继续
    // 生产环境中 Windows BCryptGenRandom 和 Linux /dev/urandom 不应同时失败
    // 如果到达这里说明系统环境异常，直接 panic 避免静默降级到不安全随机源
    panic!(
        "fill_random: 安全随机源不可用 (Windows BCryptGenRandom 和 Linux /dev/urandom 均失败)。\
         密码学操作需要安全随机源，无法降级到伪随机数生成器。"
    );
}

/// 生成指定长度的随机字节向量
pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    fill_random(&mut buf);
    buf
}
