//! 行级 SecureRecord 存储安全层
//!
//! 该模块提供可插拔 Provider 与二进制 SecureRecord，供存储后端在落盘字节层透明封装。

mod codec;
mod gmcrypto_provider;
mod internal_provider;
mod provider;
pub(crate) mod provider_utils;
mod record_ops;
mod selector;
mod types;

pub use codec::{decode_record, encode_record, is_secure_record};
pub use gmcrypto_provider::GmCryptoProvider;
pub use internal_provider::InternalProvider;
pub use provider::CryptoProvider;
pub use record_ops::{open_record, seal_record};
#[cfg(test)]
pub(crate) use selector::provider_for_test;
pub use selector::{provider_from_env, SharedCryptoProvider};
pub use types::{EncryptedBlob, SecureRecord, ENC_SM4_GCM, SIG_NONE, SIG_SM2};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::PksResult;
    use crate::storage::pks_backend::{CompactValue, StorageBackend};
    use std::collections::HashMap;

    struct FakeProvider;

    impl CryptoProvider for FakeProvider {
        fn provider_id(&self) -> &'static str {
            "fake"
        }
        fn sm3_hash(&self, data: &[u8]) -> [u8; 32] {
            fake_hash(data)
        }
        fn sm4_gcm_encrypt(&self, plaintext: &[u8], _aad: &[u8]) -> PksResult<EncryptedBlob> {
            Ok(EncryptedBlob {
                alg: ENC_SM4_GCM,
                ciphertext: plaintext.iter().map(|b| b ^ 0x5A).collect(),
            })
        }
        fn sm4_gcm_decrypt(&self, blob: &EncryptedBlob, _aad: &[u8]) -> PksResult<Vec<u8>> {
            Ok(blob.ciphertext.iter().map(|b| b ^ 0x5A).collect())
        }
        fn sm4_gcm_encrypt_with_key(
            &self,
            _key: &[u8; 16],
            plaintext: &[u8],
            aad: &[u8],
        ) -> PksResult<EncryptedBlob> {
            self.sm4_gcm_encrypt(plaintext, aad)
        }
        fn sm4_gcm_decrypt_with_key(
            &self,
            _key: &[u8; 16],
            blob: &EncryptedBlob,
            aad: &[u8],
        ) -> PksResult<Vec<u8>> {
            self.sm4_gcm_decrypt(blob, aad)
        }
        fn sm2_sign(&self, data: &[u8]) -> PksResult<Vec<u8>> {
            Ok(fake_hash(data).to_vec())
        }
        fn sm2_verify(&self, data: &[u8], sig: &[u8]) -> PksResult<bool> {
            Ok(sig == fake_hash(data).as_slice())
        }
        fn sm9_wrap_dek(&self, _key_len: usize) -> PksResult<(Vec<u8>, Vec<u8>, Vec<u8>)> {
            Err(crate::error::PksError::StorageError("fake no sm9".into()))
        }
        fn sm9_unwrap_dek(
            &self,
            _user_id: &[u8],
            _wrapped: &[u8],
            _key_len: usize,
        ) -> PksResult<Vec<u8>> {
            Err(crate::error::PksError::StorageError("fake no sm9".into()))
        }
    }

    fn fake_hash(data: &[u8]) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, b) in data.iter().enumerate() {
            out[i % 32] ^= *b;
        }
        out
    }

    #[test]
    fn test_secure_record_roundtrip() {
        let provider = FakeProvider;
        let plaintext = b"row-bytes";
        let sealed = seal_record(&provider, plaintext).unwrap();
        assert!(is_secure_record(&sealed));
        let opened = open_record(Some(&provider), &sealed).unwrap();
        assert_eq!(opened, plaintext);
    }

    #[test]
    fn test_secure_record_tamper_fails() {
        let provider = FakeProvider;
        let mut sealed = seal_record(&provider, b"row-bytes").unwrap();
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        assert!(open_record(Some(&provider), &sealed).is_err());
    }

    #[test]
    fn test_bitcask_secure_record_read_write_path() {
        let backend = crate::storage::BitcaskBackend::open_memory_secure_for_test().unwrap();
        let mut values = HashMap::new();
        values.insert("v".to_string(), serde_json::json!(42));
        backend.insert("secure_rows", 1, values).unwrap();
        let raw = backend
            .engine
            .get("secure_rows", &1i64.to_le_bytes())
            .unwrap()
            .unwrap();
        assert!(is_secure_record(&raw));
        let record = decode_record(&raw).unwrap();
        assert!(!record.wrapped_dek.is_empty());
        assert!(!record.sm9_user_id.is_empty());
        let row = backend.get("secure_rows", 1).unwrap().unwrap();
        assert_eq!(row.get("v"), Some(&CompactValue::I64(42)));
    }
}
