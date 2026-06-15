//! InternalProvider：项目内置自研国密实现
//!
//! 使用现有 CryptoGuard 的 SM3/SM2，SM4-GCM 仍委托 storage::sm4_encrypt。

use super::provider::CryptoProvider;
use super::types::{EncryptedBlob, ENC_SM4_GCM};
use crate::crypto::sm2::Sm2Signature;
use crate::error::{PksError, PksResult};
use crate::storage::{CryptoGuard, Sm4Cipher};

/// 项目内置 Provider。
pub struct InternalProvider {
    guard: CryptoGuard,
    sm4: Sm4Cipher,
}

impl InternalProvider {
    /// 从环境变量创建 Provider。
    pub fn from_env() -> Option<Self> {
        Some(Self {
            guard: CryptoGuard::new().ok()?,
            sm4: Sm4Cipher::from_env()?,
        })
    }

    /// 测试用固定密钥 Provider。
    #[cfg(test)]
    pub(crate) fn new_for_test(key: [u8; 16]) -> PksResult<Self> {
        Ok(Self {
            guard: CryptoGuard::new()?,
            sm4: Sm4Cipher::new(&key),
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

    fn sm4_gcm_encrypt(&self, plaintext: &[u8], _aad: &[u8]) -> PksResult<EncryptedBlob> {
        Ok(EncryptedBlob {
            alg: ENC_SM4_GCM,
            ciphertext: self.sm4.encrypt(plaintext),
        })
    }

    fn sm4_gcm_decrypt(&self, blob: &EncryptedBlob, _aad: &[u8]) -> PksResult<Vec<u8>> {
        if blob.alg != ENC_SM4_GCM {
            return Err(PksError::StorageError("不支持的加密算法".into()));
        }
        self.sm4
            .decrypt(&blob.ciphertext)
            .ok_or_else(|| PksError::StorageError("SM4-GCM 解密或认证失败".into()))
    }

    fn sm4_gcm_encrypt_with_key(
        &self,
        key: &[u8; 16],
        plaintext: &[u8],
        _aad: &[u8],
    ) -> PksResult<EncryptedBlob> {
        let sm4 = Sm4Cipher::new(key);
        Ok(EncryptedBlob {
            alg: ENC_SM4_GCM,
            ciphertext: sm4.encrypt(plaintext),
        })
    }

    fn sm4_gcm_decrypt_with_key(
        &self,
        key: &[u8; 16],
        blob: &EncryptedBlob,
        _aad: &[u8],
    ) -> PksResult<Vec<u8>> {
        if blob.alg != ENC_SM4_GCM {
            return Err(PksError::StorageError("不支持的加密算法".into()));
        }
        let sm4 = Sm4Cipher::new(key);
        sm4.decrypt(&blob.ciphertext)
            .ok_or_else(|| PksError::StorageError("SM4-GCM 解密或认证失败".into()))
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
    let signature = Sm2Signature::from_bytes(&sig_bytes);
    Ok(guard.verify(data, &signature))
}
