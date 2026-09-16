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
use pks_common::error::PksResult;
use pks_bitcask::core::StorageCore;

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
/// 保留仅为向后兼容和测试，生产环境请使用 Sm4CbcEncryptor。
#[deprecated(note = "XorEncryptor provides no security; use Sm4CbcEncryptor")]
pub struct XorEncryptor {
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

pub struct Sm4CbcEncryptor {
    #[cfg(feature = "crypto-gm")]
    cipher: Sm4Cipher,
    // A-71：固定 IV 会导致相同明文产生相同密文（模式泄露）。
    // 保留字段仅为兼容 `new(key, iv)` 构造签名；encrypt/decrypt 不再使用它。
    #[allow(dead_code)]
    iv: [u8; 16],
}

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
                "SM4 decryption failed: ciphertext shorter than 16 bytes (missing IV prefix)".to_string(),
            ));
        }
        let mut iv = [0u8; 16];
        iv.copy_from_slice(&ciphertext[..16]);
        self.cipher
            .decrypt_cbc(&iv, &ciphertext[16..])
            .ok_or_else(|| pks_common::error::PksError::StorageError("SM4 decryption failed".to_string()))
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

    #[test]
    fn xor_encryptor_roundtrip_and_key_guard() {
        #[allow(deprecated)]
        let e = XorEncryptor::new(b"key123".to_vec()).unwrap();
        let data = b"hello world";
        let ct = e.encrypt(data).unwrap();
        assert_ne!(ct, data, "加密改变字节");
        assert_eq!(e.decrypt(&ct).unwrap(), data, "XOR 对称往返");
        // 空 key 拒绝（除零守卫）
        #[allow(deprecated)]
        assert!(XorEncryptor::new(vec![]).is_err());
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
