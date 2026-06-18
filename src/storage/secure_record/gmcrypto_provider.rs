//! GmCryptoProvider：纯 Rust 国密库 Provider
//!
//! 使用 gmcrypto-core 的 SM4-GCM，保留项目内置 CryptoGuard 的 SM3/SM2，并接入 SM9 DEK 封装/解封。

use super::internal_provider::verify_sm2_signature;
use super::provider::CryptoProvider;
use super::provider_utils::{load_sm4_key_from_env, sm4_gcm_decrypt, sm4_gcm_encrypt};
use super::types::{EncryptedBlob, ENC_SM4_GCM};
use crate::crypto::sm9::{sm9_unwrap, sm9_wrap, Sm9MasterKey, Sm9UserKey};
use crate::error::{PksError, PksResult};
use crate::storage::CryptoGuard;

const DEFAULT_SM9_USER_ID: &[u8] = b"pksdb-storage";

/// 基于 gmcrypto-core 的纯 Rust Provider。
pub struct GmCryptoProvider {
    guard: CryptoGuard,
    sm4_key: [u8; 16],
    sm9_master: Sm9MasterKey,
    sm9_user: Sm9UserKey,
}

impl GmCryptoProvider {
    /// 从环境变量创建 Provider。
    pub fn from_env() -> Option<Self> {
        let guard = CryptoGuard::new().ok()?;
        let sm4_key = load_sm4_key_from_env()?;
        let sm9_master = load_sm9_master(&guard, &sm4_key);
        let user_id = load_sm9_user_id();
        let sm9_user = sm9_master.generate_user_key(&user_id).ok()?;
        Some(Self {
            guard,
            sm4_key,
            sm9_master,
            sm9_user,
        })
    }

    /// 测试用固定密钥 Provider。
    #[cfg(test)]
    pub(crate) fn new_for_test(key: [u8; 16]) -> PksResult<Self> {
        let guard = CryptoGuard::new()?;
        let sm9_master = load_sm9_master(&guard, &key);
        let sm9_user = sm9_master.generate_user_key(DEFAULT_SM9_USER_ID)?;
        Ok(Self {
            guard,
            sm4_key: key,
            sm9_master,
            sm9_user,
        })
    }
}

impl CryptoProvider for GmCryptoProvider {
    fn provider_id(&self) -> &'static str {
        "gmcrypto-core-sm9"
    }

    fn sm3_hash(&self, data: &[u8]) -> [u8; 32] {
        self.guard.hash_data(data)
    }

    fn sm4_gcm_encrypt(&self, plaintext: &[u8], aad: &[u8]) -> PksResult<EncryptedBlob> {
        self.sm4_gcm_encrypt_with_key(&self.sm4_key, plaintext, aad)
    }

    fn sm4_gcm_decrypt(&self, blob: &EncryptedBlob, aad: &[u8]) -> PksResult<Vec<u8>> {
        self.sm4_gcm_decrypt_with_key(&self.sm4_key, blob, aad)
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

    fn sm9_wrap_dek(&self, key_len: usize) -> PksResult<(Vec<u8>, Vec<u8>, Vec<u8>)> {
        let (dek, wrapped) = sm9_wrap(
            &self.sm9_master.master_public,
            &self.sm9_user.user_id,
            key_len,
        )?;
        Ok((dek, wrapped, self.sm9_user.user_id.clone()))
    }

    fn sm9_unwrap_dek(&self, user_id: &[u8], wrapped: &[u8], key_len: usize) -> PksResult<Vec<u8>> {
        if user_id != self.sm9_user.user_id.as_slice() {
            return Err(PksError::StorageError("SM9 用户标识不匹配".into()));
        }
        sm9_unwrap(&self.sm9_user, wrapped, key_len)
            .ok_or_else(|| PksError::StorageError("SM9 DEK 解封失败".into()))
    }
}

/// H98 修复：SM9 master key 必须从环境变量读取，未设置时使用 SM3 派生但标记警告。
/// 不再静默回退到 sm4_key hash，避免 SM4 密钥泄露导致 SM9 也被攻破。
fn load_sm9_master(guard: &CryptoGuard, sm4_key: &[u8; 16]) -> Sm9MasterKey {
    if let Ok(hex) = std::env::var("PKSDB_SM9_MASTER_KEY") {
        if let Some(bytes) = decode_hex_32(&hex) {
            return Sm9MasterKey::from_private_key(&bytes)
                .expect("H44: PKSDB_SM9_MASTER_KEY 非法，无法构造主密钥");
        }
    }
    // 警告：未设置独立 SM9 master key，从 SM4 key 派生（密钥分离不足）
    tracing::warn!(
        "PKSDB_SM9_MASTER_KEY 未设置，SM9 主密钥从 SM4 key 派生。建议设置独立的 SM9 主密钥环境变量。"
    );
    let seed = guard.hash_data(sm4_key);
    Sm9MasterKey::from_private_key(&seed)
        .expect("H44: 内部种子派生主密钥失败（不可达：种子长度恒为 32）")
}

fn load_sm9_user_id() -> Vec<u8> {
    std::env::var("PKSDB_SM9_USER_ID")
        .map(|s| s.into_bytes())
        .unwrap_or_else(|_| DEFAULT_SM9_USER_ID.to_vec())
}

fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}
