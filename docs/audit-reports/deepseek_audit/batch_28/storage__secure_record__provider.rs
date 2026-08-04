//! SecureRecord Provider trait
//!
//! 只定义存储安全层需要的密码能力，不绑定具体实现。

use super::provider_utils::{sm4_gcm_decrypt_blob, sm4_gcm_encrypt_blob};
use super::types::{EncryptedBlob, SIG_SM2};
use crate::error::PksResult;

/// 国密 Provider 能力抽象。
pub trait CryptoProvider: Send + Sync {
    /// Provider 标识。
    fn provider_id(&self) -> &'static str;
    /// SM3 摘要。
    fn sm3_hash(&self, data: &[u8]) -> [u8; 32];
    /// 兼容模式 SM4-GCM 加密。
    fn sm4_gcm_encrypt(&self, plaintext: &[u8], aad: &[u8]) -> PksResult<EncryptedBlob>;
    /// 兼容模式 SM4-GCM 解密。
    fn sm4_gcm_decrypt(&self, blob: &EncryptedBlob, aad: &[u8]) -> PksResult<Vec<u8>>;
    /// 指定 DEK 的 SM4-GCM 加密。
    fn sm4_gcm_encrypt_with_key(
        &self,
        key: &[u8; 16],
        plaintext: &[u8],
        aad: &[u8],
    ) -> PksResult<EncryptedBlob> {
        sm4_gcm_encrypt_blob(key, plaintext, aad)
    }
    /// 指定 DEK 的 SM4-GCM 解密。
    fn sm4_gcm_decrypt_with_key(
        &self,
        key: &[u8; 16],
        blob: &EncryptedBlob,
        aad: &[u8],
    ) -> PksResult<Vec<u8>> {
        sm4_gcm_decrypt_blob(key, blob, aad)
    }
    /// SM2 签名。
    fn sm2_sign(&self, data: &[u8]) -> PksResult<Vec<u8>>;
    /// SM2 验签。
    fn sm2_verify(&self, data: &[u8], sig: &[u8]) -> PksResult<bool>;
    /// SM9 封装 DEK，返回明文 DEK、封装材料和用户标识。
    fn sm9_wrap_dek(&self, key_len: usize) -> PksResult<(Vec<u8>, Vec<u8>, Vec<u8>)>;
    /// SM9 解封 DEK。
    fn sm9_unwrap_dek(&self, user_id: &[u8], wrapped: &[u8], key_len: usize) -> PksResult<Vec<u8>>;
}

/// 当前 Provider 是否支持该签名算法。
pub fn is_supported_signature(alg: u8) -> bool {
    alg == SIG_SM2
}
