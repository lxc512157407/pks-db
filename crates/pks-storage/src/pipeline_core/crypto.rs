use pks_bitcask::core::StorageCore;
use pks_common::error::PksResult;
/// CryptoLayer — 加密管道层
///
/// 职责：在写入 Core 前加密 value，读取时解密
///
/// 数据流：
/// ```text
///   写入：put_raw(k,v) → encrypt(v) → Core.put_raw(k, encrypted_v)
///   读取：get_raw(k)   → Core.get_raw(k) → decrypt(v)
/// ```
///
/// 注意：key 不加密（否则无法索引）
#[cfg(feature = "crypto-gm")]
#[cfg(feature = "crypto-gm")]
use pks_crypto::crypto::sm4::Sm4Cipher;

pub trait Encryptor: Send + Sync {
    fn encrypt(&self, plaintext: &[u8]) -> PksResult<Vec<u8>>;
    fn decrypt(&self, ciphertext: &[u8]) -> PksResult<Vec<u8>>;
}

pub struct PassthroughEncryptor;

impl Encryptor for PassthroughEncryptor {
    fn encrypt(&self, plaintext: &[u8]) -> PksResult<Vec<u8>> {
        Ok(plaintext.to_vec())
    }

    fn decrypt(&self, ciphertext: &[u8]) -> PksResult<Vec<u8>> {
        Ok(ciphertext.to_vec())
    }
}

/// XorEncryptor 仅做字节级异或，不提供任何密码学安全性。
/// 保留仅为向后兼容和测试；生产环境请使用 [`Sm4GcmEncryptor`]（AEAD）。
#[deprecated(note = "XorEncryptor provides no security; use Sm4GcmEncryptor (AEAD) instead")]
pub struct XorEncryptor  {
    key: Vec<u8>,
}

#[allow(deprecated)]
impl XorEncryptor {
    /// 创建 XorEncryptor，key 不能为空（空 key 会导致 encrypt/decrypt 除零 panic）。
    pub fn new(key: Vec<u8>) -> PksResult<Self> {
        if key.is_empty() {
            return Err(pks_common::error::PksError::ValidationError(
                "XorEncryptor key must not be empty".to_string(),
            ));
        }
        Ok(Self { key })
    }
}

#[allow(deprecated)]
impl Encryptor for XorEncryptor {
    fn encrypt(&self, plaintext: &[u8]) -> PksResult<Vec<u8>> {
        let mut result = Vec::with_capacity(plaintext.len());
        for (i, &byte) in plaintext.iter().enumerate() {
            result.push(byte ^ self.key[i % self.key.len()]);
        }
        Ok(result)
    }

    fn decrypt(&self, ciphertext: &[u8]) -> PksResult<Vec<u8>> {
        self.encrypt(ciphertext)
    }
}

/// **P1-X1 推荐通道**：SM4-GCM（AEAD）加密器。
///
/// 输出格式与 `pks_crypto` 一致：`nonce(12) || tag(16) || ciphertext`。
/// 解密时先验 GHASH 标签再返回明文——**篡改密文会解密失败**（返回 Err），
/// 而 CBC 无 MAC，密文可被位翻转/重排且解出合法明文（完整性缺口）。
///
/// AAD：本 trait 的 `encrypt(&self, plaintext)` 不携带关联数据（无 key/表
/// 上下文），故传空 AAD；需要绑定表/键上下文的调用方请直接使用
/// `pks_crypto::crypto::sm4::Sm4Cipher::encrypt_with_random_nonce(pt, aad)`。
pub struct Sm4GcmEncryptor {
    #[cfg(feature = "crypto-gm")]
    cipher: Sm4Cipher,
}

impl Sm4GcmEncryptor {
    #[cfg(feature = "crypto-gm")]
    pub fn new(key: &[u8]) -> PksResult<Self> {
        if key.len() != 16 {
            return Err(pks_common::error::PksError::StorageError(
                "SM4 key must be 16 bytes".to_string(),
            ));
        }
        let mut key_arr = [0u8; 16];
        key_arr.copy_from_slice(key);
        Ok(Self {
            cipher: Sm4Cipher::new(&key_arr),
        })
    }
}

#[cfg(feature = "crypto-gm")]
impl Encryptor for Sm4GcmEncryptor {
    fn encrypt(&self, plaintext: &[u8]) -> PksResult<Vec<u8>> {
        self.cipher.encrypt_with_random_nonce(plaintext, &[])
    }

    fn decrypt(&self, ciphertext: &[u8]) -> PksResult<Vec<u8>> {
        self.cipher
            .decrypt_with_random_nonce(ciphertext, &[])
            .ok_or_else(|| {
                pks_common::error::PksError::StorageError(
                    "SM4-GCM decryption failed: tag mismatch / malformed ciphertext".to_string(),
                )
            })
    }
}

/// SM4-CBC 加密器（**非 AEAD，已废弃**）。
///
/// 每次加密生成随机 IV 作为密文前缀（A-71 修复了固定 IV 的模式泄露），
/// 但 **CBC 不提供完整性/认证**：攻击者可直接翻转密文位、重排密文块，
/// 解密仍会成功并返回被篡改的明文（无 MAC 校验 = 无 tamper detection）。
/// 生产环境请用 [`Sm4GcmEncryptor`]。保留本类型仅为已落盘 CBC 数据的
/// 读取兼容，新写入不要用它。
#[deprecated(note = "CBC has no integrity protection; use Sm4GcmEncryptor (AEAD)")]
pub struct Sm4CbcEncryptor {
    #[cfg(feature = "crypto-gm")]
    cipher: Sm4Cipher,
    // A-71：固定 IV 会导致相同明文产生相同密文（模式泄露）。
    // 保留字段仅为兼容 `new(key, iv)` 构造签名；encrypt/decrypt 不再使用它。
    #[allow(dead_code)]
    iv: [u8; 16],
}

#[allow(deprecated)]
impl Sm4CbcEncryptor {
    #[cfg(feature = "crypto-gm")]
    pub fn new(key: &[u8], iv: &[u8; 16]) -> PksResult<Self> {
        if key.len() != 16 {
            return Err(pks_common::error::PksError::StorageError(
                "SM4 key must be 16 bytes".to_string(),
            ));
        }
        let mut key_arr = [0u8; 16];
        key_arr.copy_from_slice(key);
        Ok(Self {
            cipher: Sm4Cipher::new(&key_arr),
            iv: *iv,
        })
    }
}

#[cfg(feature = "crypto-gm")]
#[allow(deprecated)]
impl Encryptor for Sm4CbcEncryptor {
    fn encrypt(&self, plaintext: &[u8]) -> PksResult<Vec<u8>> {
        // A-71 修复：每次加密生成随机 IV，作为密文前缀传输。
        // CBC 固定 IV 是密码学致命错误：相同明文 → 相同密文 + 模式泄露。
        let mut iv = [0u8; 16];
        pks_crypto::crypto::rng::fill_random(&mut iv)?;
        let ct = self.cipher.encrypt_cbc(&iv, plaintext);
        let mut result = Vec::with_capacity(16 + ct.len());
        result.extend_from_slice(&iv);
        result.extend_from_slice(&ct);
        Ok(result)
    }

    fn decrypt(&self, ciphertext: &[u8]) -> PksResult<Vec<u8>> {
        // A-71：密文前 16 字节为随机 IV，其余为实际密文。
        if ciphertext.len() < 16 {
            return Err(pks_common::error::PksError::StorageError(
                "SM4 decryption failed: ciphertext shorter than 16 bytes (missing IV prefix)"
                    .to_string(),
            ));
        }
        let mut iv = [0u8; 16];
        iv.copy_from_slice(&ciphertext[..16]);
        self.cipher
            .decrypt_cbc(&iv, &ciphertext[16..])
            .ok_or_else(|| {
                pks_common::error::PksError::StorageError("SM4 decryption failed".to_string())
            })
    }
}

pub struct CryptoLayer {
    core: Box<dyn StorageCore>,
    encryptor: Box<dyn Encryptor>,
}

impl CryptoLayer {
    pub fn new(core: Box<dyn StorageCore>, encryptor: Box<dyn Encryptor>) -> Self {
        Self { core, encryptor }
    }
}

impl StorageCore for CryptoLayer {
    fn get_raw(&self, key: &[u8]) -> PksResult<Option<Vec<u8>>> {
        match self.core.get_raw(key)? {
            Some(encrypted) => {
                let decrypted = self.encryptor.decrypt(encrypted.as_slice())?;
                Ok(Some(decrypted))
            }
            None => Ok(None),
        }
    }

    fn put_raw(&self, key: &[u8], value: &[u8]) -> PksResult<()> {
        let encrypted = self.encryptor.encrypt(value)?;
        self.core.put_raw(key, encrypted.as_slice())
    }

    fn delete_raw(&self, key: &[u8]) -> PksResult<()> {
        self.core.delete_raw(key)
    }

    fn exists_raw(&self, key: &[u8]) -> PksResult<bool> {
        self.core.exists_raw(key)
    }

    fn flush(&self) -> PksResult<()> {
        self.core.flush()
    }

    fn engine_name(&self) -> &str {
        "crypto_layer"
    }
}

#[cfg(test)]
mod crypto_layer_tests {
    use super::*;
    use pks_bitcask::bitcask::core::BitcaskCore;

    #[test]
    fn passthrough_encryptor_identity() {
        let e = PassthroughEncryptor;
        assert_eq!(e.encrypt(b"abc").unwrap(), b"abc");
        assert_eq!(e.decrypt(b"abc").unwrap(), b"abc");
        assert!(e.encrypt(&[]).unwrap().is_empty());
    }

    // `#[allow(deprecated)]` 必须挂在函数级：挂在 `assert!` 语句上会被 rustc
    // 判为"作用于宏调用"而忽略（既有告警，顺手清理——CI 是 -D warnings）。
    #[test]
    #[allow(deprecated)]
    fn xor_encryptor_roundtrip_and_key_guard() {
        let e = XorEncryptor::new(b"key123".to_vec()).unwrap();
        let data = b"hello world";
        let ct = e.encrypt(data).unwrap();
        assert_ne!(ct, data, "加密改变字节");
        assert_eq!(e.decrypt(&ct).unwrap(), data, "XOR 对称往返");
        // 空 key 拒绝（除零守卫）
        assert!(XorEncryptor::new(vec![]).is_err());
    }

    /// P1-X1：SM4-GCM（AEAD）往返 + 篡改必失败。
    ///
    /// 对照意义：CBC 版本无 MAC，翻转密文位仍能"解密成功"；GCM 必须拒绝。
    #[cfg(feature = "crypto-gm")]
    #[test]
    fn sm4_gcm_encryptor_roundtrip_and_tamper_rejected() {
        let key = [0x11u8; 16];
        let e = Sm4GcmEncryptor::new(&key).unwrap();
        let pt = b"secret payload for AEAD check";

        let ct1 = e.encrypt(pt).unwrap();
        let ct2 = e.encrypt(pt).unwrap();
        assert_ne!(ct1, ct2, "随机 nonce：同明文两次密文不同");
        assert_eq!(e.decrypt(&ct1).unwrap(), pt, "往返");

        // 篡改密文最后一个字节 → 标签校验失败（CBC 会静默解出乱码）
        let mut tampered = ct1.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        assert!(
            e.decrypt(&tampered).is_err(),
            "篡改密文必须解密失败（AEAD 完整性）"
        );

        // 篡改 tag 区（nonce 12 之后的 16 字节）同样必须失败
        let mut tampered_tag = ct1.clone();
        tampered_tag[12] ^= 0x80;
        assert!(e.decrypt(&tampered_tag).is_err(), "篡改 tag 必须失败");

        // 过短密文（不足 nonce+tag）→ 失败而非 panic
        assert!(e.decrypt(&[0u8; 8]).is_err());

        // key 长度校验
        assert!(Sm4GcmEncryptor::new(&[0u8; 15]).is_err());
    }

    /// P1-X1 反向留证：CBC 无完整性保护——篡改密文仍可能解密"成功"。
    /// 此测试锁住"为什么必须迁到 GCM"的事实，不是为了鼓励使用 CBC。
    #[cfg(feature = "crypto-gm")]
    #[test]
    #[allow(deprecated)]
    fn sm4_cbc_has_no_integrity_protection() {
        let key = [0x22u8; 16];
        let e = Sm4CbcEncryptor::new(&key, &[0u8; 16]).unwrap();
        let ct = e.encrypt(b"0123456789abcdef0123456789abcdef").unwrap();
        let mut flipped = ct.clone();
        // 翻转密文正文首字节（跳过 16 字节 IV 前缀）
        flipped[16] ^= 0x01;
        let out = e.decrypt(&flipped);
        assert!(
            out.is_ok(),
            "CBC 无 MAC：篡改仍能解密（这正是废弃它的理由）"
        );
        assert_ne!(out.unwrap().as_slice(), b"0123456789abcdef0123456789abcdef");
    }

    #[test]
    fn crypto_layer_put_get_roundtrip() {
        let layer = CryptoLayer::new(
            Box::new(BitcaskCore::open_memory().unwrap()),
            Box::new(PassthroughEncryptor),
        );
        layer.put_raw(b"k", b"secret").unwrap();
        assert_eq!(layer.get_raw(b"k").unwrap(), Some(b"secret".to_vec()));
        assert!(layer.exists_raw(b"k").unwrap());
        assert_eq!(layer.engine_name(), "crypto_layer");
        // 不存在的 key → None（不进 decrypt）
        assert_eq!(layer.get_raw(b"nope").unwrap(), None);
        layer.delete_raw(b"k").unwrap();
        assert!(!layer.exists_raw(b"k").unwrap());
        layer.flush().unwrap();
    }
}
