/// SM4-GCM 信创加密层
///
/// 符合国密标准 GM/T 0009，用于信创合规场景。
///
/// 设计：
/// - 透明加密/解密，上层无需感知
/// - Tag bit 7 (0x80) 标记已加密记录（format.rs 预留）
/// - 16 字节 SM4 密钥 + 12 字节随机 nonce
/// - GCM 认证标签 16 字节（防篡改）
/// - nonce 自动管理：加密时生成随机 nonce，附在密文前面
///
/// 密文格式：[nonce:12][ciphertext:N][tag:16]
/// 总开销：12 + 16 = 28 字节（对大 value 可忽略）
///
/// ---
/// A51: 与 `crate::crypto::sm4::Sm4Cipher` 的关系说明
///
/// 存在两个 Sm4Cipher 实现，当前**故意保留双实现**，不可直接合并：
///
/// | 维度       | storage::sm4_encrypt::Sm4Cipher      | crypto::sm4::Sm4Cipher            |
/// |-----------|--------------------------------------|-----------------------------------|
/// | 后端       | 外部 crate `sm4_gcm`（硬件加速可用）   | 纯 Rust 自研（零外部依赖）          |
/// | 内部字段   | `Sm4Key`（原始密钥）                  | `rk: [u32; 32]`（32 轮轮密钥）     |
/// | 模式       | 仅 GCM（带认证标签，防篡改）           | ECB/CBC/CTR（块级原语）            |
/// | API        | `encrypt/decrypt`（高层，自动 nonce） | `encrypt_block/decrypt_block`（低层）|
/// | 用途       | 存储层透明加密（value 落盘加密）        | 密码学原语层（供 SM9/其他协议组合） |
///
/// 统一计划（未来）：
/// 1. 在 `crypto::sm4` 上实现 GCM 模式（已有 CTR + GHASH 基础）
/// 2. 将本文件改为 `pub use crate::crypto::sm4::Sm4Cipher;` 的 re-export
/// 3. 迁移 `from_env` / `encrypt` / `decrypt` 为 `crypto::sm4::Sm4Cipher` 的方法
/// 4. 移除对 `sm4_gcm` 外部 crate 的依赖
///
/// 当前不合并的原因：两者 API 签名与字段完全不同，强制 re-export 会破坏
/// 存储层 `encrypt/decrypt` 接口与 `sm4_gcm` 的 GCM 认证语义。
use sm4_gcm::Sm4Key;

/// SM4 密钥大小（128-bit）
pub const SM4_KEY_SIZE: usize = 16;

/// GCM nonce 大小（96-bit，标准推荐）
pub const SM4_NONCE_SIZE: usize = 12;

/// GCM 认证标签大小（128-bit）
pub const SM4_TAG_SIZE: usize = 16;

/// 加密开销 = nonce + tag
pub const SM4_OVERHEAD: usize = SM4_NONCE_SIZE + SM4_TAG_SIZE;

/// SM4-GCM 加密器
pub struct Sm4Cipher {
    key: Sm4Key,
}

impl Sm4Cipher {
    /// 从 16 字节密钥创建加密器
    pub fn new(key_bytes: &[u8; SM4_KEY_SIZE]) -> Self {
        Self {
            key: Sm4Key(*key_bytes),
        }
    }

    /// 从环境变量加载密钥
    /// 环境变量 PKSDB_SM4_KEY 应为 32 字节十六进制字符串
    pub fn from_env() -> Option<Self> {
        let key_hex = std::env::var("PKSDB_SM4_KEY").ok()?;
        if key_hex.len() != 32 {
            return None;
        }
        let mut key_bytes = [0u8; SM4_KEY_SIZE];
        hex_decode(&key_hex, &mut key_bytes)?;
        Some(Self::new(&key_bytes))
    }

    /// 加密数据，返回 nonce + ciphertext + tag
    pub fn encrypt(&self, plaintext: &[u8]) -> Vec<u8> {
        let nonce = generate_nonce();
        let ciphertext = sm4_gcm::sm4_gcm_encrypt(&self.key, &nonce, plaintext);

        // 组装：nonce + ciphertext（已包含 tag）
        let mut result = Vec::with_capacity(SM4_NONCE_SIZE + ciphertext.len());
        result.extend_from_slice(&nonce);
        result.extend_from_slice(&ciphertext);
        result
    }

    /// 解密数据，输入为 nonce + ciphertext + tag
    pub fn decrypt(&self, data: &[u8]) -> Option<Vec<u8>> {
        if data.len() < SM4_OVERHEAD {
            return None;
        }

        let nonce = &data[..SM4_NONCE_SIZE];
        let ciphertext_with_tag = &data[SM4_NONCE_SIZE..];

        sm4_gcm::sm4_gcm_decrypt(&self.key, nonce, ciphertext_with_tag).ok()
    }
}

/// 生成 12 字节随机 nonce
fn generate_nonce() -> [u8; SM4_NONCE_SIZE] {
    let mut nonce = [0u8; SM4_NONCE_SIZE];
    // 使用系统随机源
    getrandom(&mut nonce);
    nonce
}

/// 跨平台随机数生成
fn getrandom(buf: &mut [u8]) {
    // Windows: 使用 BCryptGenRandom（系统加密级随机源）
    #[cfg(target_os = "windows")]
    {
        #[link(name = "bcrypt")]
        extern "system" {
            fn BCryptGenRandom(
                hAlgorithm: *mut std::ffi::c_void,
                pbBuffer: *mut u8,
                cbBuffer: u32,
                dwFlags: u32,
            ) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x00000002;
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status == 0 {
            return;
        }
    }
    // Unix: 优先尝试 /dev/urandom
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            use std::io::Read;
            let _ = f.read_exact(buf);
            return;
        }
    }
    // 通用 fallback：时间 + 线性同余（nonce 唯一性保证即可）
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

/// 十六进制解码
fn hex_decode(hex: &str, out: &mut [u8]) -> Option<()> {
    if hex.len() != out.len() * 2 {
        return None;
    }
    for i in 0..out.len() {
        let byte_str = &hex[i * 2..i * 2 + 2];
        out[i] = u8::from_str_radix(byte_str, 16).ok()?;
    }
    Some(())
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

