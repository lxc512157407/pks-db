//! L0 身份模型 —— 凭证（Credential）（Plan34 拆分后本文件职责）
//!
//! Principal/PrincipalKind 与内置角色名常量（BUILTIN_SUPER_ADMIN/BUILTIN_PUBLIC）
//! 已下沉 `pks_common::principal`（hooks/distributed/mcp/ffi 多域线上身份契约），
//! 此处 re-export 保持全库 `crate::Principal` 引用零改动。
//! 本文件保留认证凭证域：Credential/CredentialKind（依赖 subtle/crypto，留 auth）。
//!
//! Principal 的核心约束：**只有经过 L0 认证（SM9 签名 / API Key 等）验证通过后，
//! 才构造 Principal**；未经认证的自报身份（如旧 `req.via.agent_id`）不构成
//! Principal。这是修复"身份自报"地基漏洞的核心约束。

use std::fmt;

pub use pks_common::principal::{BUILTIN_PUBLIC, BUILTIN_SUPER_ADMIN, Principal, PrincipalKind};

/// 凭证类型 —— 决定如何验证主体身份
///
/// 对应设计文档 §5.2，按主体 / 形态可选。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialKind {
    /// API Key（SM3 哈希常量时间比较，复用现有 http_security 的 ct_eq）
    ApiKey,
    /// SM2 独立密钥对签名（超管 bootstrap / HSM / 外部 IdP 桥）
    Sm2Signed,
    /// SM9 基于标识的签名（机器主体首选，信创合规）
    Sm9Signed,
    /// 密码（SM3 哈希，人用）
    Password,
    /// JWT（对接外部 IdP，人用）
    Jwt,
}

impl fmt::Display for CredentialKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CredentialKind::ApiKey => write!(f, "api_key"),
            CredentialKind::Sm2Signed => write!(f, "sm2_signed"),
            CredentialKind::Sm9Signed => write!(f, "sm9_signed"),
            CredentialKind::Password => write!(f, "password"),
            CredentialKind::Jwt => write!(f, "jwt"),
        }
    }
}

/// 凭证记录 —— 存储于系统目录表 `_pks_credentials`
///
/// **安全约束**：`key_hash` 存 SM3 摘要，绝不存明文；敏感字段用 SM4-GCM 封装
/// （复用 [`pks_crypto::crypto::sm4`]）。
#[derive(Debug, Clone)]
pub struct Credential {
    /// 所属主体 id
    pub principal_id: String,
    /// 凭证类型
    pub kind: CredentialKind,
    /// API Key / 密码的 SM3 摘要（32 字节）；签名类凭证为 None
    pub key_hash: Option<[u8; 32]>,
    /// 过期时间戳（Unix 秒）；None = 永不过期
    pub expires_at: Option<u64>,
}

impl Credential {
    /// 常量时间校验 key hash（防计时侧信道）
    pub fn verify_key(&self, candidate: &[u8]) -> bool {
        match self.key_hash {
            Some(expected) => {
                use subtle::ConstantTimeEq;
                candidate.ct_eq(&expected).into()
            }
            None => false,
        }
    }

    /// 是否过期
    pub fn is_expired(&self, now: u64) -> bool {
        self.expires_at.is_some_and(|exp| now >= exp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_verify_key_constant_time() {
        let cred = Credential {
            principal_id: "u1".into(),
            kind: CredentialKind::ApiKey,
            key_hash: Some([7u8; 32]),
            expires_at: None,
        };
        assert!(cred.verify_key(&[7u8; 32]));
        assert!(!cred.verify_key(&[8u8; 32]));
    }

    #[test]
    fn credential_expiry() {
        let cred = Credential {
            principal_id: "u1".into(),
            kind: CredentialKind::ApiKey,
            key_hash: None,
            expires_at: Some(1000),
        };
        assert!(!cred.is_expired(999));
        assert!(cred.is_expired(1000));
        assert!(cred.is_expired(1001));
    }
}

#[cfg(test)]
mod credential_display_tests {
    use super::*;

    #[test]
    fn credential_kind_display_all_variants() {
        assert_eq!(CredentialKind::ApiKey.to_string(), "api_key");
        assert_eq!(CredentialKind::Sm2Signed.to_string(), "sm2_signed");
        assert_eq!(CredentialKind::Sm9Signed.to_string(), "sm9_signed");
        assert_eq!(CredentialKind::Password.to_string(), "password");
        assert_eq!(CredentialKind::Jwt.to_string(), "jwt");
    }

    #[test]
    fn verify_key_none_hash_always_false() {
        // 签名类凭证 key_hash=None：verify_key 恒 false（不存在可比对密钥）
        let cred = Credential {
            principal_id: "u".into(),
            kind: CredentialKind::Sm9Signed,
            key_hash: None,
            expires_at: None,
        };
        assert!(!cred.verify_key(&[]));
        assert!(!cred.verify_key(&[0u8; 32]));
    }

    #[test]
    fn verify_key_requires_exact_32_bytes() {
        let cred = Credential {
            principal_id: "u".into(),
            kind: CredentialKind::ApiKey,
            key_hash: Some([7u8; 32]),
            expires_at: None,
        };
        // 长度不同的候选必 false（ct_eq 域外）
        assert!(!cred.verify_key(&[7u8; 31]));
        assert!(cred.verify_key(&[7u8; 32]));
    }

    #[test]
    fn is_expired_none_never_expires() {
        let cred = Credential {
            principal_id: "u".into(),
            kind: CredentialKind::Password,
            key_hash: None,
            expires_at: None,
        };
        assert!(!cred.is_expired(0));
        assert!(!cred.is_expired(u64::MAX), "None = 永不过期");
    }

    #[test]
    fn builtin_role_names_stable() {
        // 内置角色名是全库契约（rbac/owner_stamp/session 共用），锁死防漂移
        assert_eq!(BUILTIN_SUPER_ADMIN, "super_admin");
        assert_eq!(BUILTIN_PUBLIC, "public");
    }
}
