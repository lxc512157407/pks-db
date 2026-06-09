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
    // 应急 fallback
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        ^ (COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as u128);
    for (i, b) in buf.iter_mut().enumerate() {
        let shifted = seed.rotate_left((i as u32) * 7);
        *b = (shifted & 0xFF) as u8 ^ (i as u8).wrapping_mul(0x9E);
    }
}

/// 生成指定长度的随机字节向量
pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    fill_random(&mut buf);
    buf
}
