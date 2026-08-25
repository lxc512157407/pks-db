#![cfg(feature = "crypto-gm")]
//! crypto 深度 bug 猎杀测试

use pks_db::storage::core::StorageCore;
use pks_db::storage::pipeline_core::crypto::{
    CryptoLayer, Encryptor, PassthroughEncryptor, Sm4CbcEncryptor,
};

fn make_memory_core() -> Box<dyn StorageCore> {
    struct MemoryCore {
        data: std::sync::Mutex<std::collections::HashMap<Vec<u8>, Vec<u8>>>,
    }
    impl StorageCore for MemoryCore {
        fn get_raw(&self, key: &[u8]) -> pks_db::error::PksResult<Option<Vec<u8>>> {
            Ok(self.data.lock().unwrap().get(key).cloned())
        }
        fn put_raw(&self, key: &[u8], value: &[u8]) -> pks_db::error::PksResult<()> {
            self.data
                .lock()
                .unwrap()
                .insert(key.to_vec(), value.to_vec());
            Ok(())
        }
        fn delete_raw(&self, key: &[u8]) -> pks_db::error::PksResult<()> {
            self.data.lock().unwrap().remove(key);
            Ok(())
        }
        fn exists_raw(&self, key: &[u8]) -> pks_db::error::PksResult<bool> {
            Ok(self.data.lock().unwrap().contains_key(key))
        }
        fn flush(&self) -> pks_db::error::PksResult<()> {
            Ok(())
        }
        fn engine_name(&self) -> &str {
            "memory"
        }
    }
    Box::new(MemoryCore {
        data: std::sync::Mutex::new(std::collections::HashMap::new()),
    })
}

/// BUG: SM4 解密损坏的密文
#[test]
fn bug_sm4_decrypt_corrupted_ciphertext() {
    let key = vec![1u8; 16];
    let iv = [0u8; 16];
    let encryptor = Sm4CbcEncryptor::new(&key, &iv).unwrap();

    // 正常加密
    let plaintext = b"hello world";
    let mut ciphertext = encryptor.encrypt(plaintext).unwrap();

    // 损坏密文
    if ciphertext.len() > 20 {
        ciphertext[20] ^= 0xFF;
    }

    // 解密损坏的密文
    let result = encryptor.decrypt(&ciphertext);
    // 应该失败或返回错误数据
    // 不应 panic
}

/// BUG: SM4 密文长度正好 16 字节（只有 IV）
///
/// A-71 安全修复后语义：decrypt 要求密文 = 16 字节 IV 前缀 + ≥1 块实际密文；
/// 恰好 16 字节意味着零密文块，decrypt_cbc 返回 None → Err。
/// （死文件时代断言 is_ok 是固定 IV 旧格式——相同明文产生相同密文，已废弃。）
#[test]
fn bug_sm4_decrypt_only_iv() {
    let key = vec![1u8; 16];
    let iv = [0u8; 16];
    let encryptor = Sm4CbcEncryptor::new(&key, &iv).unwrap();

    // 只有 IV，没有实际密文
    let ciphertext = vec![0u8; 16];
    let result = encryptor.decrypt(&ciphertext);
    // 现行契约：拒绝（零密文块无合法 padding）
    assert!(result.is_err());
}

/// BUG: PassthroughCryptoLayer 往返一致性
#[test]
fn bug_passthrough_roundtrip() {
    let core = make_memory_core();
    let encryptor = Box::new(PassthroughEncryptor);
    let layer = CryptoLayer::new(core, encryptor);

    // 多次写入
    for i in 0..100 {
        let key = format!("key{}", i);
        let value = format!("value{}", i);
        layer.put_raw(key.as_bytes(), value.as_bytes()).unwrap();
    }

    // 验证所有数据
    for i in 0..100 {
        let key = format!("key{}", i);
        let expected = format!("value{}", i);
        let actual = layer.get_raw(key.as_bytes()).unwrap().unwrap();
        assert_eq!(actual, expected.as_bytes());
    }
}

/// BUG: 密钥全零
#[test]
fn bug_sm4_all_zero_key() {
    let key = vec![0u8; 16];
    let iv = [0u8; 16];
    let encryptor = Sm4CbcEncryptor::new(&key, &iv).unwrap();

    let plaintext = b"test";
    let ciphertext = encryptor.encrypt(plaintext).unwrap();
    let decrypted = encryptor.decrypt(&ciphertext).unwrap();
    assert_eq!(decrypted, plaintext);
}
