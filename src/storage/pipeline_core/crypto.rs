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
use crate::crypto::sm4::Sm4Cipher;
use crate::error::PksResult;
use crate::storage::core::StorageCore;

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

pub struct XorEncryptor {
    key: Vec<u8>,
}

impl XorEncryptor {
    pub fn new(key: Vec<u8>) -> Self {
        Self { key }
    }
}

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
    cipher: Sm4Cipher,
    iv: [u8; 16],
}

impl Sm4CbcEncryptor {
    pub fn new(key: &[u8], iv: &[u8; 16]) -> PksResult<Self> {
        if key.len() != 16 {
            return Err(crate::error::PksError::StorageError(
                "SM4 密钥必须为 16 字节".to_string(),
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

impl Encryptor for Sm4CbcEncryptor {
    fn encrypt(&self, plaintext: &[u8]) -> PksResult<Vec<u8>> {
        Ok(self.cipher.encrypt_cbc(&self.iv, plaintext))
    }

    fn decrypt(&self, ciphertext: &[u8]) -> PksResult<Vec<u8>> {
        self.cipher
            .decrypt_cbc(&self.iv, ciphertext)
            .ok_or_else(|| crate::error::PksError::StorageError("SM4 解密失败".to_string()))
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
