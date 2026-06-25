//! InternalProvider：项目内置自研国密实现
//!
//! 使用现有 CryptoGuard 的 SM3/SM2，SM4-GCM 与 SM2 验签委托 provider_utils 共享实现。

use super::provider::CryptoProvider;
use super::provider_utils::{
    load_sm4_key_from_env, sm4_gcm_decrypt_blob, sm4_gcm_encrypt_blob, verify_sm2_signature,
};
use super::types::EncryptedBlob;
use crate::error::{PksError, PksResult};
use crate::storage::CryptoGuard;
use zeroize::ZeroizeOnDrop;

/// 项目内置 Provider。
///
/// 安全：sm4_key / guard 在 Drop 时通过 ZeroizeOnDrop 自动清零。
#[derive(ZeroizeOnDrop)]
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

    /// 测试用固定密钥 Provider（铁律 16/17：迁移到 tests/ 后必须可访问）。
    #[doc(hidden)]
    pub fn new_for_test(key: [u8; 16]) -> PksResult<Self> {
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
        sm4_gcm_encrypt_blob(&self.sm4_key, plaintext, aad)
    }

    fn sm4_gcm_decrypt(&self, blob: &EncryptedBlob, aad: &[u8]) -> PksResult<Vec<u8>> {
        sm4_gcm_decrypt_blob(&self.sm4_key, blob, aad)
    }

    fn sm4_gcm_encrypt_with_key(
        &self,
        key: &[u8; 16],
        plaintext: &[u8],
        aad: &[u8],
    ) -> PksResult<EncryptedBlob> {
        sm4_gcm_encrypt_blob(key, plaintext, aad)
    }

    fn sm4_gcm_decrypt_with_key(
        &self,
        key: &[u8; 16],
        blob: &EncryptedBlob,
        aad: &[u8],
    ) -> PksResult<Vec<u8>> {
        sm4_gcm_decrypt_blob(key, blob, aad)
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
