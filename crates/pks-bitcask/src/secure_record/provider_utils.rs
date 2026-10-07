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
        // 🟡 修复（2026-09-17 覆盖测试实测发现）：短输入切片越界 panic——
        // 契约是 Option（调用方按 None 处理），改 get 判界防 panic
        let pair = hex.get(i * 2..i * 2 + 2)?;
        out[i] = u8::from_str_radix(pair, 16).ok()?;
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
        // SAFETY: `buf.as_mut_ptr()` 指向 `buf.len()` 字节的可写内存，`n` 等于其长度；
        // 标志 2 为 BCRYPT_USE_SYSTEM_PREFERRED_RNG，忽略 h 参数（传入 null 安全）；
        // BCryptGenRandom 具有稳定的 C ABI，无未定义行为。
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

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod provider_utils_tests {
    use super::*;

    // ── tag 位操作（无 feature 门）──

    /// set/clear/is 三方一致：bit7 置位清除往返，低 7 位保持
    #[test]
    fn encrypted_tag_bit_ops() {
        // 纯记录：低 7 位全组合
        for low in 0u8..0x80 {
            let tagged = set_encrypted_tag(low);
            assert_eq!(tagged, low | 0x80);
            assert!(is_encrypted(tagged));
            assert_eq!(clear_encrypted_tag(tagged), low, "clear 恢复原低 7 位");
            assert!(!is_encrypted(low), "低 7 位本身不加密");
        }
    }

    /// decode_hex_16：合法 32 hex → 16 字节；奇数长/非 hex/长度错 → None
    #[test]
    fn decode_hex_16_matrix() {
        let good = "000102030405060708090a0B0C0D0E0F";
        let key = decode_hex_16(good).expect("大小写混合合法 hex");
        assert_eq!(key[0], 0x00);
        assert_eq!(key[15], 0x0F);

        assert!(decode_hex_16("00").is_none(), "长度不足（修复后 None 不 panic）");
        // 超长：外层 env 已查 32，decode 宽松取前 16 字节对（契约锁定）
        let overlong = decode_hex_16(&"ab".repeat(17)).expect("超长取前缀");
        assert_eq!(overlong[0], 0xAB);
        assert!(decode_hex_16(&"zz".repeat(16)).is_none(), "非 hex 字符");
    }

    /// SM4 常量契约：nonce 12 / tag 16 / overhead 28
    #[test]
    fn sm4_size_constants() {
        assert_eq!(SM4_KEY_SIZE, 16);
        assert_eq!(SM4_NONCE_SIZE, 12);
        assert_eq!(SM4_TAG_SIZE, 16);
        assert_eq!(SM4_OVERHEAD, 28);
    }

    /// load_sm4_key_from_env：设置后可读、污染后 None、未设 None（恢复环境避免污染兄弟测试）
    #[test]
    fn load_sm4_key_from_env_roundtrip() {
        // 2024 edition 起 env 变更函数为 unsafe（多线程 UB 面），测试内显式块
        unsafe { std::env::remove_var("PKSDB_SM4_KEY") };
        assert!(load_sm4_key_from_env().is_none(), "未设置 → None");

        unsafe { std::env::set_var("PKSDB_SM4_KEY", "00112233445566778899aabbccddeeff") };
        let key = load_sm4_key_from_env().expect("合法 32 hex 应解析");
        assert_eq!(key[0], 0x00);
        assert_eq!(key[15], 0xFF);

        unsafe { std::env::set_var("PKSDB_SM4_KEY", "short") };
        assert!(load_sm4_key_from_env().is_none(), "长度非 32 → None");

        unsafe { std::env::remove_var("PKSDB_SM4_KEY") };
    }

    // ── SM4-GCM 加解密（crypto-gm 面）──

    #[cfg(feature = "crypto-gm")]
    fn key16(seed: u8) -> [u8; 16] {
        [seed; 16]
    }

    /// generate_nonce：非零熵（两次不同 + 非全零）
    #[cfg(feature = "crypto-gm")]
    #[test]
    fn generate_nonce_random_and_distinct() {
        let n1 = generate_nonce().expect("OS 随机源");
        let n2 = generate_nonce().expect("OS 随机源");
        assert_eq!(n1.len(), SM4_NONCE_SIZE);
        assert!(n1.iter().any(|&b| b != 0), "nonce 非全零");
        assert_ne!(n1, n2, "两次随机应不同（2^96 碰撞概率忽略）");
    }

    /// encrypt/decrypt 往返（含 AAD 绑定）
    #[cfg(feature = "crypto-gm")]
    #[test]
    fn sm4_gcm_roundtrip_with_aad() {
        let key = key16(7);
        let pt = b"hello pks-db secret payload";
        let aad = b"table:users";

        let ct = sm4_gcm_encrypt(&key, pt, aad).expect("加密");
        assert_eq!(ct.len(), SM4_OVERHEAD + pt.len(), "密文 = nonce+tag+明文长");
        // nonce 不复用：两次加密密文不同
        let ct2 = sm4_gcm_encrypt(&key, pt, aad).expect("加密");
        assert_ne!(ct, ct2, "随机 nonce 下相同明文密文不同");

        let back = sm4_gcm_decrypt(&key, aad, &ct).expect("解密");
        assert_eq!(back, pt);
    }

    /// AAD 不匹配 → 解密失败（认证失败）
    #[cfg(feature = "crypto-gm")]
    #[test]
    fn sm4_gcm_wrong_aad_fails() {
        let key = key16(9);
        let ct = sm4_gcm_encrypt(&key, b"data", b"aad-correct").expect("加密");
        let r = sm4_gcm_decrypt(&key, b"aad-wrong", &ct);
        assert!(r.is_err(), "AAD 绑定校验失败必须拒绝");
    }

    /// 过短密文 → 显式错误（短于 overhead）
    #[cfg(feature = "crypto-gm")]
    #[test]
    fn sm4_gcm_too_short_rejected() {
        let key = key16(1);
        assert!(sm4_gcm_decrypt(&key, b"", &[0u8; 10]).is_err(), "10 < 28 overhead");
        // 恰等 overhead（空明文）→ 合法结构（认证决定成败）
        let ct = sm4_gcm_encrypt(&key, b"", b"").expect("空明文可加密");
        assert_eq!(ct.len(), SM4_OVERHEAD);
    }

    /// blob 封装往返 + 算法标识不匹配拒绝
    #[cfg(feature = "crypto-gm")]
    #[test]
    fn blob_roundtrip_and_alg_mismatch() {
        let key = key16(3);
        let blob = sm4_gcm_encrypt_blob(&key, b"payload", b"aad").expect("blob 加密");
        assert_eq!(blob.alg, ENC_SM4_GCM, "算法标识 SM4-GCM");

        let back = sm4_gcm_decrypt_blob(&key, &blob, b"aad").expect("blob 解密");
        assert_eq!(back, b"payload");

        let mut wrong_alg = blob.clone();
        wrong_alg.alg = 0xFF;
        assert!(sm4_gcm_decrypt_blob(&key, &wrong_alg, b"aad").is_err(), "未知算法拒绝");
    }
}
