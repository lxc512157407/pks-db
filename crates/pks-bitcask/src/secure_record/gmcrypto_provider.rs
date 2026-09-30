//! GmCryptoProvider：纯 Rust 国密库 Provider
//!
//! 使用自研 SM4-GCM（Plan 15 S15.1），保留项目内置 CryptoGuard 的 SM3/SM2，并接入 SM9 DEK 封装/解封。
//! SM4-GCM blob 封装与 SM2 验签委托 provider_utils 共享实现（铁律 22）。

use super::provider::CryptoProvider;
use super::provider_utils::{load_sm4_key_from_env, verify_sm2_signature};
use super::types::EncryptedBlob;
use pks_crypto::crypto::sm9::{Sm9MasterKey, Sm9UserKey, sm9_unwrap, sm9_wrap};
use pks_common::error::{PksError, PksResult};
use crate::crypto_guard::CryptoGuard;
use zeroize::Zeroize;

// P1-X4（B）：加密密钥文件 + Argon2id KEK 派生所需依赖
use std::path::Path;
use serde::{Deserialize, Serialize};
use argon2::{Algorithm, Argon2, Params, Version};
use pks_crypto::crypto::rng;

const DEFAULT_SM9_USER_ID: &[u8] = b"pksdb-storage";

/// 基于自研 SM4-GCM 的纯 Rust Provider。
///
/// 安全：sm4_key 在 Drop 时清零；guard/sm9_master/sm9_user 通过各自的 Drop 自动级联清零。
pub struct GmCryptoProvider {
    guard: CryptoGuard,
    sm4_key: [u8; 16],
    sm9_master: Sm9MasterKey,
    sm9_user: Sm9UserKey,
}

impl Drop for GmCryptoProvider {
    fn drop(&mut self) {
        self.sm4_key.zeroize();
    }
}

impl GmCryptoProvider {
    /// 从环境变量创建 Provider。
    ///
    /// H98 修复：SM9 master key 必须通过 `PKSDB_SM9_MASTER_KEY` 环境变量提供。
    /// 如果未设置，返回 None（不回退到 SM4 key 派生）。
    pub fn from_env() -> Option<Self> {
        let guard = CryptoGuard::new().ok()?;
        let sm4_key = load_sm4_key_from_env()?;
        let sm9_master = load_sm9_master().or_else(|| {
            tracing::error!(
                "PKSDB_SM9_MASTER_KEY not set; cannot create GmCryptoProvider. \
                 Set env PKSDB_SM9_MASTER_KEY (64-character hex string)"
            );
            None
        })?;
        // P1-X4（B）告警：主密钥经明文 env 落地是 at-rest 暴露。生产应改用加密密钥文件
        // （`GmCryptoProvider::from_key_file`），口令经 Argon2id 派生 KEK 解密。
        tracing::warn!(
            "master key landed in plaintext env (PKSDB_SM4_KEY / PKSDB_SM9_MASTER_KEY), \
             at-rest exposure risk; use encrypted key file (from_key_file) in production, \
             passphrase derives KEK via Argon2id; plaintext env path is deprecated"
        );
        let user_id = load_sm9_user_id();
        let sm9_user = sm9_master.generate_user_key(&user_id).ok()?;
        Some(Self {
            guard,
            sm4_key,
            sm9_master,
            sm9_user,
        })
    }
}

// ─────────────────────────────────────────────────────────────
// P1-X4（B）：加密密钥文件 + Argon2id KEK 派生
//
// 动机：明文环境变量（PKSDB_SM4_KEY / PKSDB_SM9_MASTER_KEY）落地主密钥存在
// at-rest 暴露风险。改为把主密钥写入一个经口令保护的加密密钥文件，启动时用
// 口令经 Argon2id 派生 KEK（SM4-128），再用 SM4-GCM 解密文件中的主密钥。
// 语义对标 MySQL 启动需口令解锁 keyring：口令错 → SM4-GCM 认证失败 → 拒绝，
// 不会回退到明文 env 路径。
// ─────────────────────────────────────────────────────────────

/// 密钥文件魔数（防止误读非密钥文件）。
const KEYFILE_MAGIC: &str = "PKSDB-KEYFILE";
/// 密钥文件格式版本。
const KEYFILE_VERSION: u32 = 1;
/// 密钥文件 blob 的 GCM 附加认证数据（绑定"这是 PKS-DB 密钥文件"语义）。
const KEYFILE_AAD: &[u8] = b"PKSDB-KEYFILE-v1";
/// KEK 长度 = SM4 密钥长度（128-bit）。
const KEK_LEN: usize = 16;
/// 密钥文件 Argon2id 参数（memory-hard，非热路径）：64 MiB / 3 轮 / 4 并行。
const KF_ARGON2_M_KIB: u32 = 64 * 1024;
const KF_ARGON2_T: u32 = 3;
const KF_ARGON2_P: u32 = 4;
/// 盐长度（16 字节 CSPRNG）。
const KF_SALT_LEN: usize = 16;

/// 密钥文件外层结构（明文头 + 加密 blob）。
#[derive(Serialize, Deserialize)]
struct KeyFileOuter {
    magic: String,
    version: u32,
    kdf: KdfParams,
    /// blob 的 GCM AAD（与 KEYFILE_AAD 一致，冗余存储以便校验）。
    aad: String,
    /// hex(SM4-GCM(KEK, aad, inner_json))。
    blob: String,
}

#[derive(Serialize, Deserialize)]
struct KdfParams {
    alg: String,
    m_kib: u32,
    t: u32,
    p: u32,
    salt_hex: String,
}

/// 密钥文件内层结构（被加密的主体）：主密钥明文（与 env 变量同格式）。
#[derive(Serialize, Deserialize)]
struct KeyFileInner {
    /// PKSDB_SM4_KEY 同款：32 hex → 16 字节 SM4 密钥。
    sm4_key_hex: String,
    /// PKSDB_SM9_MASTER_KEY 同款：64 hex → 32 字节 SM9 主私钥。
    sm9_master_hex: String,
}

/// 创建密钥文件时回传的明文主密钥（一次性可见，便于离线备份 / 仍可设 env）。
#[derive(Debug, Clone)]
pub struct KeyFileSecrets {
    pub sm4_key_hex: String,
    pub sm9_master_hex: String,
}

/// Argon2id 从口令派生 KEK（SM4-128）。
fn derive_kek(passphrase: &str, salt: &[u8], m_kib: u32, t: u32, p: u32) -> PksResult<[u8; KEK_LEN]> {
    let params = Params::new(m_kib, t, p, None)
        .map_err(|e| PksError::ValidationError(pks_common::i18n::msg("argon2 parameters invalid: {0}", &[&e.to_string()])))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut kek = [0u8; KEK_LEN];
    argon2
        .hash_password_into(passphrase.as_bytes(), salt, &mut kek)
        .map_err(|e| PksError::ValidationError(pks_common::i18n::msg("argon2 KEK derivation failed: {0}", &[&e.to_string()])))?;
    Ok(kek)
}

/// 通用定长 hex 解码（长度不符返回 None，不放行）。
fn hex_to_fixed<const N: usize>(s: &str) -> Option<[u8; N]> {
    let bytes = hex::decode(s).ok()?;
    if bytes.len() != N {
        return None;
    }
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes);
    Some(out)
}

impl GmCryptoProvider {
    /// 从加密密钥文件创建 Provider（P1-X4 B 核心交付）。
    ///
    /// 流程：读文件 → 解析外层（KDF 参数 + 加密 blob）→ Argon2id(口令, 盐) 派生
    /// KEK → SM4-GCM 解密 blob → 内层 JSON → 还原 SM4/SM9 主密钥 → 构造 Provider。
    ///
    /// 口令错误会自然触发 SM4-GCM 认证失败（返回 Err），不会回退到明文 env。
    pub fn from_key_file(path: &Path, passphrase: &str) -> PksResult<Self> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| PksError::StorageError(pks_common::i18n::msg("reading key file {0} failed: {1}", &[&path.display().to_string(), &e.to_string()])))?;
        let outer: KeyFileOuter = serde_json::from_str(&raw)
            .map_err(|e| PksError::StorageError(pks_common::i18n::msg("key file JSON parse failed: {0}", &[&e.to_string()])))?;

        if outer.magic != KEYFILE_MAGIC {
            return Err(PksError::StorageError(
                pks_common::i18n::msg("key file magic mismatch (possibly not a PKS-DB key file)", &[]).into(),
            ));
        }
        if outer.version != KEYFILE_VERSION {
            return Err(PksError::StorageError(pks_common::i18n::msg(
                "key file version unsupported: {0} (expected {1})",
                &[&outer.version.to_string(), &KEYFILE_VERSION.to_string()],
            )));
        }
        if outer.kdf.alg != "argon2id" {
            return Err(PksError::StorageError(pks_common::i18n::msg(
                "unsupported KDF algorithm: {0}",
                &[&outer.kdf.alg],
            )));
        }

        let salt = hex_to_fixed::<KF_SALT_LEN>(&outer.kdf.salt_hex)
            .ok_or_else(|| PksError::StorageError(pks_common::i18n::msg("key file salt length invalid", &[]).into()))?;
        let kek = derive_kek(passphrase, &salt, outer.kdf.m_kib, outer.kdf.t, outer.kdf.p)?;

        let blob = hex::decode(&outer.blob)
            .map_err(|_| PksError::StorageError(pks_common::i18n::msg("key file blob is not hex", &[]).into()))?;
        // AAD：优先用文件冗余存储值，回退到常量（兼容手工生成）。
        let aad: &[u8] = if outer.aad.is_empty() {
            KEYFILE_AAD
        } else {
            outer.aad.as_bytes()
        };
        let inner_json = super::provider_utils::sm4_gcm_decrypt(&kek, aad, &blob)?;

        let inner: KeyFileInner = serde_json::from_slice(&inner_json)
            .map_err(|e| PksError::StorageError(pks_common::i18n::msg("key file inner parse failed (passphrase may be wrong): {0}", &[&e.to_string()])))?;

        let sm4_key = hex_to_fixed::<16>(&inner.sm4_key_hex)
            .ok_or_else(|| PksError::StorageError(pks_common::i18n::msg("sm4_key_hex length invalid", &[]).into()))?;
        let sm9_bytes = hex_to_fixed::<32>(&inner.sm9_master_hex)
            .ok_or_else(|| PksError::StorageError(pks_common::i18n::msg("sm9_master_hex length invalid", &[]).into()))?;
        let sm9_master = Sm9MasterKey::from_private_key(&sm9_bytes)?;

        let guard = CryptoGuard::new()
            .or_else(|_| Err(PksError::StorageError(pks_common::i18n::msg("CryptoGuard initialization failed", &[]).into())))?;
        let user_id = load_sm9_user_id();
        let sm9_user = sm9_master
            .generate_user_key(&user_id)
            .map_err(|e| PksError::StorageError(pks_common::i18n::msg("SM9 user key generation failed: {0}", &[&e.to_string()])))?;

        Ok(Self { guard, sm4_key, sm9_master, sm9_user })
    }

    /// 创建加密密钥文件（随机生成 SM4/SM9 主密钥并写盘）。
    ///
    /// 返回明文主密钥（一次性可见）。运维应离线备份该密文并销毁回显。
    /// 明文 env 路径可由此退役：启动时改走 [`from_key_file`]。
    pub fn create_key_file(path: &Path, passphrase: &str) -> PksResult<KeyFileSecrets> {
        // 随机盐
        let mut salt = [0u8; KF_SALT_LEN];
        rng::fill_random(&mut salt)?;
        // 随机 SM4 密钥
        let mut sm4_key = [0u8; 16];
        rng::fill_random(&mut sm4_key)?;
        // 随机 SM9 主私钥：from_private_key 拒绝 ≥ 曲线阶 n 的值（约 50%），循环重试。
        let sm9_master_hex = loop {
            let mut sm9_bytes = [0u8; 32];
            rng::fill_random(&mut sm9_bytes)?;
            match Sm9MasterKey::from_private_key(&sm9_bytes) {
                Ok(_) => break hex::encode(sm9_bytes),
                Err(_) => continue,
            }
        };

        let secrets = KeyFileSecrets {
            sm4_key_hex: hex::encode(sm4_key),
            sm9_master_hex,
        };

        // 派生 KEK 并加密内层
        let kek = derive_kek(passphrase, &salt, KF_ARGON2_M_KIB, KF_ARGON2_T, KF_ARGON2_P)?;
        let inner = KeyFileInner {
            sm4_key_hex: secrets.sm4_key_hex.clone(),
            sm9_master_hex: secrets.sm9_master_hex.clone(),
        };
        let inner_json = serde_json::to_vec(&inner)
            .map_err(|e| PksError::StorageError(pks_common::i18n::msg("inner serialization failed: {0}", &[&e.to_string()])))?;
        let blob = super::provider_utils::sm4_gcm_encrypt(&kek, &inner_json, KEYFILE_AAD)?;

        let outer = KeyFileOuter {
            magic: KEYFILE_MAGIC.to_string(),
            version: KEYFILE_VERSION,
            kdf: KdfParams {
                alg: "argon2id".to_string(),
                m_kib: KF_ARGON2_M_KIB,
                t: KF_ARGON2_T,
                p: KF_ARGON2_P,
                salt_hex: hex::encode(salt),
            },
            aad: String::from_utf8_lossy(KEYFILE_AAD).to_string(),
            blob: hex::encode(blob),
        };
        let out = serde_json::to_string_pretty(&outer)
            .map_err(|e| PksError::StorageError(pks_common::i18n::msg("key file serialization failed: {0}", &[&e.to_string()])))?;

        std::fs::write(path, out).map_err(|e| {
            PksError::StorageError(pks_common::i18n::msg("writing key file {0} failed: {1}", &[&path.display().to_string(), &e.to_string()]))
        })?;
        // 尽量收紧权限（Unix）；Windows 忽略。
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        // 擦除栈上主密钥副本
        sm4_key.zeroize();
        Ok(secrets)
    }

    /// 从环境变量读取密钥文件 + 口令（便捷入口）。
    ///
    /// - `PKSDB_KEYFILE`：加密密钥文件路径（未设置 → None，交给调用方 env 明文回退）。
    /// - `PKSDB_KEYFILE_PASSPHRASE_FILE`：口令文件路径（优先，推荐）。
    /// - `PKSDB_KEYFILE_PASSPHRASE`：口令（环境变量，仅自动化用，弱于文件）。
    pub fn from_key_file_env() -> Option<Self> {
        let path = std::env::var("PKSDB_KEYFILE").ok()?;
        let passphrase = match std::env::var("PKSDB_KEYFILE_PASSPHRASE_FILE") {
            Ok(pf) => match std::fs::read_to_string(&pf) {
                Ok(mut s) => {
                    if s.ends_with('\n') {
                        s.pop();
                        if s.ends_with('\r') {
                            s.pop();
                        }
                    }
                    s
                }
                Err(e) => {
                    tracing::error!(error = %e, "failed to read PKSDB_KEYFILE_PASSPHRASE_FILE");
                    return None;
                }
            },
            Err(_) => match std::env::var("PKSDB_KEYFILE_PASSPHRASE") {
                Ok(p) => p,
                Err(_) => {
                    tracing::error!(
                        "key file configured (PKSDB_KEYFILE) but passphrase missing (PKSDB_KEYFILE_PASSPHRASE / _FILE)"
                    );
                    return None;
                }
            },
        };
        match Self::from_key_file(Path::new(&path), &passphrase) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::error!(error = %e, "failed to construct provider from key file (wrong passphrase or corrupted file)");
                None
            }
        }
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
            return Err(PksError::StorageError("SM9 user identifier mismatch".into()));
        }
        sm9_unwrap(&self.sm9_master.master_public, wrapped, key_len, user_id)
    }
}

/// H98 修复：SM9 master key 必须从环境变量读取。
/// 启用 GmCryptoProvider 时必须设置 `PKSDB_SM9_MASTER_KEY`，否则返回 None。
/// 这确保了 SM4 key 与 SM9 master key 之间的密钥分离。
fn load_sm9_master() -> Option<Sm9MasterKey> {
    let hex = std::env::var("PKSDB_SM9_MASTER_KEY").ok()?;
    let bytes = decode_hex_32(&hex).or_else(|| {
        tracing::error!("PKSDB_SM9_MASTER_KEY invalid format (64-character hex string required)");
        None
    })?;
    Sm9MasterKey::from_private_key(&bytes)
        .map_err(|e| {
            tracing::error!("PKSDB_SM9_MASTER_KEY cannot construct the SM9 master key: {}", e);
            e
        })
        .ok()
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

#[cfg(test)]
#[path = "gmcrypto_provider_tests.rs"]
mod tests;
