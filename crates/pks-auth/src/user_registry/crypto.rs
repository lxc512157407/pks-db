use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use pks_common::error::{PksError, PksResult};
use std::sync::OnceLock;
use subtle::ConstantTimeEq;

// ── 口令哈希（argon2id）──────────────────────────────────────────────

/// 口令 → argon2id PHC 串（盐来自项目 CSPRNG——不引 rand OsRng 依赖面）。
pub fn hash_password(password: &str) -> PksResult<String> {
    let mut salt_bytes = [0u8; 16];
    pks_crypto::crypto::rng::fill_random(&mut salt_bytes)?;
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|e| PksError::ValidationError(format!("salt encode failed: {e}")))?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| PksError::ValidationError(format!("argon2 hash failed: {e}")))
}

/// 校验口令 vs PHC 串（解析失败 = 不匹配，不 panic）。
pub fn verify_phc(password: &str, phc: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// dummy PHC（首次调用对固定随机口令哈希一次，进程内复用）——
/// 登录层对未知用户照跑一次 verify，抹平"用户存在与否"的时间差。
pub fn dummy_phc() -> &'static str {
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY.get_or_init(|| {
        hash_password("__pks_dummy_password_for_timing__").unwrap_or_else(|_| String::new())
    })
}

// ── API Key 生成 ──────────────────────────────────────────────────────

/// 生成 per-user API Key（CSPRNG 32B，hex 呈现）。明文仅此一次可见。
pub fn generate_api_key() -> PksResult<String> {
    let mut buf = [0u8; 32];
    pks_crypto::crypto::rng::fill_random(&mut buf)?;
    Ok(format!("pksk_{}", hex::encode(buf)))
}

/// 生成凭证 id（CSPRNG 8B hex）。
pub(super) fn generate_cred_id() -> PksResult<String> {
    let mut buf = [0u8; 8];
    pks_crypto::crypto::rng::fill_random(&mut buf)?;
    Ok(hex::encode(buf))
}

// ── 校验 ──────────────────────────────────────────────────────────────

/// 保留 id（内置身份/认证面占位，防冒名）。
pub(super) const RESERVED_USER_IDS: &[&str] =
    &["anonymous", "api-key-holder", "pgwire", "ffi-embedded"];

/// user_id 合法性：非空、≤64、字符集 [A-Za-z0-9_.-]、不含 ':'（owner_stamp
/// 的 "{tenant}:{id}" 分隔符——防归属值歧义）、不在保留名单。

pub(super) fn now_secs_i64() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 凭证哈希摘要（32 字节）。
///
/// crypto-gm 启用时用 SM3，关闭时降级为 SHA-256（backup_ops/audit_log 同款
/// 双分支先例）。两者均产生 32 字节摘要，hex 长度不变，仅算法不同。
/// Plan34 S4-1 随迁补齐——原根包版无门控引 sm3，no-default 面自诞生即断。
pub fn credential_hash(data: &[u8]) -> [u8; 32] {
    #[cfg(feature = "crypto-gm")]
    {
        pks_crypto::crypto::sm3::Sm3Hash::hash(data)
    }
    #[cfg(not(feature = "crypto-gm"))]
    {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(data);
        hasher.finalize().into()
    }
}

/// SM3 摘要 vs hex 串的常数时间比较（hex 解码后逐字节 ct_eq；长度不等直接
/// false——hex 定长 64，长度差异不泄漏信息）。
pub(super) fn constant_time_eq_hex(expected: &[u8; 32], hex_str: &str) -> bool {
    let Ok(decoded) = hex::decode(hex_str) else {
        return false;
    };
    if decoded.len() != expected.len() {
        return false;
    }
    decoded.as_slice().ct_eq(&expected[..]).into()
}
