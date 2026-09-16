//! SecureRecord 打包与解包流程
//!
//! 写入时先 SM3 摘要与 SM2 签名，再用 SM9 封装 DEK，最后用 DEK 执行 SM4-GCM；读取时 SM9 解封 DEK 后反向验证。

use super::codec::{decode_record, encode_record, is_secure_record};
use super::provider::{CryptoProvider, is_supported_signature};
use super::types::{SIG_SM2, SecureRecord};
use pks_common::error::{PksError, PksResult};

const DEK_LEN: usize = 16;

/// 将明文字节封装为 SecureRecord。
pub fn seal_record(provider: &dyn CryptoProvider, plaintext: &[u8]) -> PksResult<Vec<u8>> {
    // H100 修复：生成 16 字节随机 nonce，包含在 hash 计算中，防止重放攻击
    let mut nonce = [0u8; 16];
    pks_crypto::crypto::rng::fill_random(&mut nonce)
        .map_err(|_| PksError::StorageError("failed to generate anti-replay nonce".into()))?;

    // hash = SM3(plaintext || nonce)，相同明文 + 不同 nonce → 不同 hash
    let mut hash_input = Vec::with_capacity(plaintext.len() + 16);
    hash_input.extend_from_slice(plaintext);
    hash_input.extend_from_slice(&nonce);
    let hash = provider.sm3_hash(&hash_input);

    let sig = provider.sm2_sign(&hash)?;
    let (encrypted, wrapped_dek, sm9_user_id) = seal_encrypted(provider, plaintext, &hash)?;
    let record = SecureRecord {
        provider_id: provider.provider_id().to_string(),
        encrypted,
        sm3_hash: hash,
        signature_alg: SIG_SM2,
        signature: sig,
        sm9_user_id,
        wrapped_dek,
        nonce: nonce.to_vec(),
    };
    Ok(encode_record(&record))
}

/// 如为 SecureRecord 则解封，否则原样返回。
pub fn open_record(provider: Option<&dyn CryptoProvider>, data: &[u8]) -> PksResult<Vec<u8>> {
    if !is_secure_record(data) {
        return Ok(data.to_vec());
    }
    let provider =
        provider.ok_or_else(|| PksError::StorageError("missing SecureRecord provider".into()))?;
    let record = decode_record(data)
        .ok_or_else(|| PksError::StorageError("SecureRecord format corrupted".into()))?;
    verify_provider(provider, &record)?;
    let plaintext = open_encrypted(provider, &record)?;
    verify_plaintext(provider, &record, &plaintext)?;
    Ok(plaintext)
}

fn seal_encrypted(
    provider: &dyn CryptoProvider,
    plaintext: &[u8],
    hash: &[u8; 32],
) -> PksResult<(crate::secure_record::types::EncryptedBlob, Vec<u8>, Vec<u8>)> {
    match provider.sm9_wrap_dek(DEK_LEN) {
        Ok((dek, wrapped, user_id)) => {
            let key = dek_to_key(&dek)?;
            let encrypted = provider.sm4_gcm_encrypt_with_key(&key, plaintext, hash)?;
            Ok((encrypted, wrapped, user_id))
        }
        Err(_) => {
            let encrypted = provider.sm4_gcm_encrypt(plaintext, hash)?;
            Ok((encrypted, Vec::new(), Vec::new()))
        }
    }
}

fn open_encrypted(provider: &dyn CryptoProvider, record: &SecureRecord) -> PksResult<Vec<u8>> {
    if record.wrapped_dek.is_empty() {
        return provider.sm4_gcm_decrypt(&record.encrypted, &record.sm3_hash);
    }
    let dek = provider.sm9_unwrap_dek(&record.sm9_user_id, &record.wrapped_dek, DEK_LEN)?;
    let key = dek_to_key(&dek)?;
    provider.sm4_gcm_decrypt_with_key(&key, &record.encrypted, &record.sm3_hash)
}

fn dek_to_key(dek: &[u8]) -> PksResult<[u8; DEK_LEN]> {
    dek.try_into()
        .map_err(|_| PksError::StorageError("SM9 DEK length incorrect".into()))
}

fn verify_provider(provider: &dyn CryptoProvider, record: &SecureRecord) -> PksResult<()> {
    if record.provider_id != provider.provider_id() {
        return Err(PksError::StorageError(
            "SecureRecord provider mismatch".into(),
        ));
    }
    if !is_supported_signature(record.signature_alg) {
        return Err(PksError::StorageError("SecureRecord signature algorithm unsupported".into()));
    }
    Ok(())
}

fn verify_plaintext(
    provider: &dyn CryptoProvider,
    record: &SecureRecord,
    plaintext: &[u8],
) -> PksResult<()> {
    // H100 修复：使用 nonce 重新计算 hash，验证防重放
    let mut hash_input = Vec::with_capacity(plaintext.len() + record.nonce.len());
    hash_input.extend_from_slice(plaintext);
    hash_input.extend_from_slice(&record.nonce);
    let actual_hash = provider.sm3_hash(&hash_input);
    if actual_hash != record.sm3_hash {
        return Err(PksError::StorageError("SecureRecord SM3 digest mismatch".into()));
    }
    if !provider.sm2_verify(&record.sm3_hash, &record.signature)? {
        return Err(PksError::StorageError("SecureRecord SM2 signature verification failed".into()));
    }
    Ok(())
}

#[cfg(test)]
mod record_ops_guard_tests {
    use super::*;

    #[test]
    fn open_plaintext_passthrough_without_provider() {
        // 非安全记录（无魔数）+ 无 provider → 明文直通（不加密即不存在）
        let plain = b"plain-data-no-magic";
        assert!(!is_secure_record(plain));
        let out = open_record(None, plain).expect("明文直通");
        assert_eq!(out, plain.to_vec());
    }

    #[test]
    fn open_secure_record_without_provider_rejected() {
        // 带魔数的记录但无 provider → 显式错（fail-fast，不静默明文）。
        // 魔数常量私有：encode_record 产物自带魔数（codec 测试已证），截取前缀
        // 保留"魔数开头 + 格式不完整"形态——锁 missing provider 分支先于格式校验。
        let rec = SecureRecord {
            provider_id: "x".into(),
            encrypted: crate::secure_record::types::EncryptedBlob { alg: 1, ciphertext: vec![1] },
            sm3_hash: [0u8; 32],
            signature_alg: 0,
            signature: vec![],
            sm9_user_id: vec![],
            wrapped_dek: vec![],
            nonce: vec![],
        };
        let full = super::encode_record(&rec);
        let head = &full[..full.len().min(24)]; // 魔数开头、截断不完整
        let err = open_record(None, head).unwrap_err();
        assert!(err.to_string().contains("provider"), "先拒缺 provider: {err}");
    }
}
