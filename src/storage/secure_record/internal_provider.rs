//! InternalProvider：项目内置自研国密实现
//!
//! 使用现有 CryptoGuard 的 SM3/SM2，SM4-GCM 委托 provider_utils 共享实现。

use super::provider::CryptoProvider;
use super::provider_utils::{load_sm4_key_from_env, sm4_gcm_decrypt, sm4_gcm_encrypt};
use super::types::{EncryptedBlob, ENC_SM4_GCM};
use crate::crypto::sm2::Sm2Signature;
use crate::error::{PksError, PksResult};
use crate::storage::CryptoGuard;

/// 项目内置 Provider。
pub struct InternalProvider {
    guard: CryptoGuard,
    sm4_key: [u8; 16],
}

impl InternalProvider {
    /// 从环境变量创建 Provider。
    ///
    /// 使用 SM4 key 作为种子派生确定性 SM2/SM9 密钥，确保相同环境变量
    /// 产生相同的签名密钥对（save/load 一致性）。
    pub fn from_env() -> Option<Self> {
        let sm4_key = load_sm4_key_from_env()?;
        Some(Self {
            guard: CryptoGuard::from_seed(&sm4_key).ok()?,
            sm4_key,
        })
    }

    /// 测试用固定密钥 Provider。
    #[cfg(test)]
    pub(crate) fn new_for_test(key: [u8; 16]) -> PksResult<Self> {
        Ok(Self {
            guard: CryptoGuard::new()?,
            sm4_key: key,
        })
    }
}

impl CryptoProvider for InternalProvider {
    fn provider_id(&self) -> &'static str {
        "internal-sm"
    }

    fn sm3_hash(&self, data: &[u8]) -> [u8; 32] {
        self.guard.hash_data(data)
    }

    fn sm4_gcm_encrypt(&self, plaintext: &[u8], aad: &[u8]) -> PksResult<EncryptedBlob> {
        Ok(EncryptedBlob {
            alg: ENC_SM4_GCM,
            ciphertext: sm4_gcm_encrypt(&self.sm4_key, plaintext, aad)?,
        })
    }

    fn sm4_gcm_decrypt(&self, blob: &EncryptedBlob, aad: &[u8]) -> PksResult<Vec<u8>> {
        if blob.alg != ENC_SM4_GCM {
            return Err(PksError::StorageError("不支持的加密算法".into()));
        }
        sm4_gcm_decrypt(&self.sm4_key, aad, &blob.ciphertext)
    }

    fn sm4_gcm_encrypt_with_key(
        &self,
        key: &[u8; 16],
        plaintext: &[u8],
        aad: &[u8],
    ) -> PksResult<EncryptedBlob> {
        Ok(EncryptedBlob {
            alg: ENC_SM4_GCM,
            ciphertext: sm4_gcm_encrypt(key, plaintext, aad)?,
        })
    }

    fn sm4_gcm_decrypt_with_key(
        &self,
        key: &[u8; 16],
        blob: &EncryptedBlob,
        aad: &[u8],
    ) -> PksResult<Vec<u8>> {
        if blob.alg != ENC_SM4_GCM {
            return Err(PksError::StorageError("不支持的加密算法".into()));
        }
        sm4_gcm_decrypt(key, aad, &blob.ciphertext)
    }

    fn sm2_sign(&self, data: &[u8]) -> PksResult<Vec<u8>> {
        Ok(self.guard.sign(data)?.to_bytes().to_vec())
    }

    fn sm2_verify(&self, data: &[u8], sig: &[u8]) -> PksResult<bool> {
        verify_sm2_signature(&self.guard, data, sig)
    }

    fn sm9_wrap_dek(&self, _key_len: usize) -> PksResult<(Vec<u8>, Vec<u8>, Vec<u8>)> {
        Err(PksError::StorageError(
            "internal Provider 未启用 SM9 DEK 封装".into(),
        ))
    }

    fn sm9_unwrap_dek(
        &self,
        _user_id: &[u8],
        _wrapped: &[u8],
        _key_len: usize,
    ) -> PksResult<Vec<u8>> {
        Err(PksError::StorageError(
            "internal Provider 未启用 SM9 DEK 解封".into(),
        ))
    }
}

pub(crate) fn verify_sm2_signature(
    guard: &CryptoGuard,
    data: &[u8],
    sig: &[u8],
) -> PksResult<bool> {
    if sig.len() != 64 {
        return Ok(false);
    }
    let mut sig_bytes = [0u8; 64];
    sig_bytes.copy_from_slice(sig);
    let signature = Sm2Signature::from_bytes(&sig_bytes)?;
    Ok(guard.verify(data, &signature))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_internal_provider_fixed_key_encrypt_decrypt() {
        let key = [0x42u8; 16];
        let provider = InternalProvider::new_for_test(key).unwrap();
        assert_eq!(provider.provider_id(), "internal-sm");

        let plaintext = b"hello pks-db";
        let aad = b"test-aad";
        let blob = provider.sm4_gcm_encrypt(plaintext, aad).unwrap();
        let decrypted = provider.sm4_gcm_decrypt(&blob, aad).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn test_internal_provider_sm2_sign_verify() {
        let key = [0x43u8; 16];
        let provider = InternalProvider::new_for_test(key).unwrap();

        let data = b"test data for signing";
        let sig = provider.sm2_sign(data).unwrap();
        let valid = provider.sm2_verify(data, &sig).unwrap();
        assert!(valid);

        let invalid = provider.sm2_verify(b"tampered data", &sig).unwrap();
        assert!(!invalid);
    }
}
