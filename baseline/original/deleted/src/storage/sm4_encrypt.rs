/// SM4-GCM 淇″垱鍔犲瘑灞?///
/// 绗﹀悎鍥藉瘑鏍囧噯 GM/T 0009锛岀敤浜庝俊鍒涘悎瑙勫満鏅€?///
/// 璁捐锛?/// - 閫忔槑鍔犲瘑/瑙ｅ瘑锛屼笂灞傛棤闇€鎰熺煡
/// - Tag bit 7 (0x80) 鏍囪宸插姞瀵嗚褰曪紙format.rs 棰勭暀锛?/// - 16 瀛楄妭 SM4 瀵嗛挜 + 12 瀛楄妭闅忔満 nonce
/// - GCM 璁よ瘉鏍囩 16 瀛楄妭锛堥槻绡℃敼锛?/// - nonce 鑷姩绠＄悊锛氬姞瀵嗘椂鐢熸垚闅忔満 nonce锛岄檮鍦ㄥ瘑鏂囧墠闈?///
/// 瀵嗘枃鏍煎紡锛歔nonce:12][ciphertext:N][tag:16]
/// 鎬诲紑閿€锛?2 + 16 = 28 瀛楄妭锛堝澶?value 鍙拷鐣ワ級
///
/// ---
/// A51: 涓?`crate::crypto::sm4::Sm4Cipher` 鐨勫叧绯昏鏄?///
/// 瀛樺湪涓や釜 Sm4Cipher 瀹炵幇锛屽綋鍓?*鏁呮剰淇濈暀鍙屽疄鐜?*锛屼笉鍙洿鎺ュ悎骞讹細
///
/// | 缁村害       | storage::sm4_encrypt::Sm4Cipher      | crypto::sm4::Sm4Cipher            |
/// |-----------|--------------------------------------|-----------------------------------|
/// | 鍚庣       | 澶栭儴 crate `sm4_gcm`锛堢‖浠跺姞閫熷彲鐢級   | 绾?Rust 鑷爺锛堥浂澶栭儴渚濊禆锛?         |
/// | 鍐呴儴瀛楁   | `Sm4Key`锛堝師濮嬪瘑閽ワ級                  | `rk: [u32; 32]`锛?2 杞疆瀵嗛挜锛?    |
/// | 妯″紡       | 浠?GCM锛堝甫璁よ瘉鏍囩锛岄槻绡℃敼锛?          | ECB/CBC/CTR锛堝潡绾у師璇級            |
/// | API        | `encrypt/decrypt`锛堥珮灞傦紝鑷姩 nonce锛?| `encrypt_block/decrypt_block`锛堜綆灞傦級|
/// | 鐢ㄩ€?      | 瀛樺偍灞傞€忔槑鍔犲瘑锛坴alue 钀界洏鍔犲瘑锛?       | 瀵嗙爜瀛﹀師璇眰锛堜緵 SM9/鍏朵粬鍗忚缁勫悎锛?|
///
/// 缁熶竴璁″垝锛堟湭鏉ワ級锛?/// 1. 鍦?`crypto::sm4` 涓婂疄鐜?GCM 妯″紡锛堝凡鏈?CTR + GHASH 鍩虹锛?/// 2. 灏嗘湰鏂囦欢鏀逛负 `pub use crate::crypto::sm4::Sm4Cipher;` 鐨?re-export
/// 3. 杩佺Щ `from_env` / `encrypt` / `decrypt` 涓?`crypto::sm4::Sm4Cipher` 鐨勬柟娉?/// 4. 绉婚櫎瀵?`sm4_gcm` 澶栭儴 crate 鐨勪緷璧?///
/// 褰撳墠涓嶅悎骞剁殑鍘熷洜锛氫袱鑰?API 绛惧悕涓庡瓧娈靛畬鍏ㄤ笉鍚岋紝寮哄埗 re-export 浼氱牬鍧?/// 瀛樺偍灞?`encrypt/decrypt` 鎺ュ彛涓?`sm4_gcm` 鐨?GCM 璁よ瘉璇箟銆?use sm4_gcm::Sm4Key;

/// SM4 瀵嗛挜澶у皬锛?28-bit锛?pub const SM4_KEY_SIZE: usize = 16;

/// GCM nonce 澶у皬锛?6-bit锛屾爣鍑嗘帹鑽愶級
pub const SM4_NONCE_SIZE: usize = 12;

/// GCM 璁よ瘉鏍囩澶у皬锛?28-bit锛?pub const SM4_TAG_SIZE: usize = 16;

/// 鍔犲瘑寮€閿€ = nonce + tag
pub const SM4_OVERHEAD: usize = SM4_NONCE_SIZE + SM4_TAG_SIZE;

/// SM4-GCM 鍔犲瘑鍣?pub struct Sm4Cipher {
    key: Sm4Key,
}

impl Sm4Cipher {
    /// 浠?16 瀛楄妭瀵嗛挜鍒涘缓鍔犲瘑鍣?    pub fn new(key_bytes: &[u8; SM4_KEY_SIZE]) -> Self {
        Self {
            key: Sm4Key(*key_bytes),
        }
    }

    /// 浠庣幆澧冨彉閲忓姞杞藉瘑閽?    /// 鐜鍙橀噺 PKSDB_SM4_KEY 搴斾负 32 瀛楄妭鍗佸叚杩涘埗瀛楃涓?    pub fn from_env() -> Option<Self> {
        let key_hex = std::env::var("PKSDB_SM4_KEY").ok()?;
        if key_hex.len() != 32 {
            return None;
        }
        let mut key_bytes = [0u8; SM4_KEY_SIZE];
        hex_decode(&key_hex, &mut key_bytes)?;
        Some(Self::new(&key_bytes))
    }

    /// 鍔犲瘑鏁版嵁锛岃繑鍥?nonce + ciphertext + tag
    pub fn encrypt(&self, plaintext: &[u8]) -> Vec<u8> {
        let nonce = generate_nonce();
        let ciphertext = sm4_gcm::sm4_gcm_encrypt(&self.key, &nonce, plaintext);

        // 缁勮锛歯once + ciphertext锛堝凡鍖呭惈 tag锛?        let mut result = Vec::with_capacity(SM4_NONCE_SIZE + ciphertext.len());
        result.extend_from_slice(&nonce);
        result.extend_from_slice(&ciphertext);
        result
    }

    /// 瑙ｅ瘑鏁版嵁锛岃緭鍏ヤ负 nonce + ciphertext + tag
    pub fn decrypt(&self, data: &[u8]) -> Option<Vec<u8>> {
        if data.len() < SM4_OVERHEAD {
            return None;
        }

        let nonce = &data[..SM4_NONCE_SIZE];
        let ciphertext_with_tag = &data[SM4_NONCE_SIZE..];

        sm4_gcm::sm4_gcm_decrypt(&self.key, nonce, ciphertext_with_tag).ok()
    }
}

/// 鐢熸垚 12 瀛楄妭闅忔満 nonce
fn generate_nonce() -> [u8; SM4_NONCE_SIZE] {
    let mut nonce = [0u8; SM4_NONCE_SIZE];
    // 浣跨敤绯荤粺闅忔満婧?    getrandom(&mut nonce);
    nonce
}

/// 璺ㄥ钩鍙伴殢鏈烘暟鐢熸垚
fn getrandom(buf: &mut [u8]) {
    // Windows: 浣跨敤 BCryptGenRandom锛堢郴缁熷姞瀵嗙骇闅忔満婧愶級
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
    // Unix: 浼樺厛灏濊瘯 /dev/urandom
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            use std::io::Read;
            let _ = f.read_exact(buf);
            return;
        }
    }
    // 閫氱敤 fallback锛氭椂闂?+ 绾挎€у悓浣欙紙nonce 鍞竴鎬т繚璇佸嵆鍙級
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

/// 鍗佸叚杩涘埗瑙ｇ爜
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

/// 鍒ゆ柇鏄惁宸插姞瀵嗭紙妫€鏌?tag bit 7锛?#[inline]
pub fn is_encrypted(tag: u8) -> bool {
    tag & 0x80 != 0
}

/// 璁剧疆鍔犲瘑鏍囪
#[inline]
pub fn set_encrypted_tag(tag: u8) -> u8 {
    tag | 0x80
}

/// 娓呴櫎鍔犲瘑鏍囪
#[inline]
pub fn clear_encrypted_tag(tag: u8) -> u8 {
    tag & 0x7F
}
