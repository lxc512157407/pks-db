//! JWT claims 解析与 Bearer 认证——TrustedClaims/AudClaim + authenticate_bearer。

use serde::{Deserialize, Serialize};

use super::identity_map::global_map_registry;
use super::jwks::{jwks_key_count, select_key};

// ── JWT Claims（只信任字段最小集）───────────────────────────────────────

/// 仅反序列化信任的字段；其余 claims（含 `roles`）结构上不进入本模块——
/// "roles 声明注入"攻击面的第一道防线是**根本不解码它**。
#[derive(Debug, Clone, Deserialize)]
struct TrustedClaims {
    iss: String,
    sub: String,
    #[serde(default)]
    aud: Option<AudClaim>,
    exp: i64,
    #[serde(default)]
    nbf: Option<i64>,
    #[serde(default)]
    kid: Option<String>,
}

/// `aud` 兼容 string / array-of-string 两种 RFC 7519 形态。
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum AudClaim {
    One(String),
    Many(Vec<String>),
}

impl AudClaim {
    fn contains(&self, audience: &str) -> bool {
        match self {
            AudClaim::One(s) => s == audience,
            AudClaim::Many(vs) => vs.iter().any(|v| v == audience),
        }
    }
}

// ── 认证错误 ──────────────────────────────────────────────────────────

/// 认证错误（路由层据此回 401；信息面只给原因类别不给细节防探测）。
#[derive(Debug, thiserror::Error)]
pub enum JwtAuthError {
    #[error("oauth authentication disabled or no verification keys configured")]
    NotConfigured,
    #[error("bearer token malformed or signature invalid")]
    InvalidToken,
    #[error("bearer token expired or not yet valid")]
    Expired,
    #[error("bearer token audience mismatch")]
    AudienceMismatch,
    #[error("no local identity mapping for token subject")]
    UnmappedSubject,
    #[error("identity mapping revoked")]
    Revoked,
    #[error("mapped principal unknown or disabled in user directory")]
    PrincipalUnavailable,
}

/// OAuth 面运行参数（进程级；空 audience = 不校验 aud——单实例内部部署形态）。
static AUDIENCE: once_cell::sync::Lazy<parking_lot::RwLock<Option<String>>> =
    once_cell::sync::Lazy::new(|| parking_lot::RwLock::new(None));

/// 配置期望 audience（RFC 7519 `aud` 校验；	None = 跳过该维度）。
pub fn set_expected_audience(aud: Option<String>) {
    *AUDIENCE.write() = aud;
}

/// 校验 Bearer JWT → 已验证本地 Principal。
///
/// 链路：签名验签（RS256 白名单）→ exp/nbf → aud → 映射表查 `(iss, sub)`
/// → revoked 位 → UserRegistry 重读 roles/enabled（禁用即时生效）。
/// 任一环失败即整个失败（fail-closed），错误类别供 401 响应区分。
pub fn authenticate_bearer(token: &str) -> Result<crate::Principal, JwtAuthError> {
    // 1. 密钥已配置？（未配置 = oauth 面关闭，快速拒绝不解析 token）
    if jwks_key_count() == 0 {
        return Err(JwtAuthError::NotConfigured);
    }

    // 2. 解析 header 取 kid → 选验签密钥
    let header = jsonwebtoken::decode_header(token).map_err(|_| JwtAuthError::InvalidToken)?;
    // alg 白名单：RS256 only（alg=none / HS256 降级在 decode 时也会因
    // key 家族不符被 jsonwebtoken 拒绝，这里显式白名单前置）。
    if header.alg != jsonwebtoken::Algorithm::RS256 {
        return Err(JwtAuthError::InvalidToken);
    }
    let key = select_key(header.kid.as_deref()).ok_or(JwtAuthError::InvalidToken)?;
    let decoding = jsonwebtoken::DecodingKey::from_rsa_pem(key.pem.as_bytes())
        .map_err(|_| JwtAuthError::InvalidToken)?;

    // 3. 验签 + 时间窗（jsonwebtoken 校验 exp/nbf，leeway 0s 从严）。
    //    validate_aud 必须关：库默认 aud=None 时无条件拒（InvalidAudience
    //    先于我们的映射表查——"未配置 audience = 不校验该维度"的语义由第 4 步自管）。
    let mut validation = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::RS256);
    validation.leeway = 0;
    validation.validate_exp = true;
    validation.validate_nbf = true;
    validation.validate_aud = false;
    validation.required_spec_claims.clear(); // aud 自行判（可缺席），exp/sub/必校
    let data = jsonwebtoken::decode::<TrustedClaims>(token, &decoding, &validation).map_err(
        |e| match e.kind() {
            jsonwebtoken::errors::ErrorKind::ExpiredSignature => JwtAuthError::Expired,
            jsonwebtoken::errors::ErrorKind::ImmatureSignature => JwtAuthError::Expired,
            _ => JwtAuthError::InvalidToken,
        },
    )?;
    let claims = data.claims;

    // 4. aud 校验（配置了才校）
    if let Some(expected) = AUDIENCE.read().as_ref()
        && !claims.aud.as_ref().is_some_and(|a| a.contains(expected))
    {
        return Err(JwtAuthError::AudienceMismatch);
    }

    // 5. 映射表查询（revoked 位即时生效）
    let entry = global_map_registry()
        .get(&claims.iss, &claims.sub)
        .ok_or(JwtAuthError::UnmappedSubject)?;
    if entry.revoked {
        return Err(JwtAuthError::Revoked);
    }

    // 6. 本地目录权威化：id 必须存在于 __pks_users 且 enabled；roles 本地重读。
    //    目录中没有的主体 → 拒绝（不是自动注册——映射≠开户，开户走 plan31 admin 面）。
    let reg = crate::user_registry::global();
    let entry_user = reg
        .find_user(&entry.principal_id)
        .ok_or(JwtAuthError::PrincipalUnavailable)?;
    if !entry_user.enabled {
        return Err(JwtAuthError::PrincipalUnavailable);
    }
    let mut principal = crate::Principal {
        id: entry.principal_id.clone(),
        kind: match entry_user.kind.as_str() {
            "service" => crate::PrincipalKind::ServiceAccount,
            _ => crate::PrincipalKind::User,
        },
        tenant_id: None,
        roles: entry_user.roles.clone(),
        enabled: true,
    };
    // 租户以映射表为准（覆盖目录默认值——外部 IdP 才知道这个 subject 属于哪个租户）
    principal.tenant_id = if entry.tenant_id.is_empty() {
        None
    } else {
        Some(entry.tenant_id.clone())
    };
    Ok(principal)
}

#[cfg(test)]
mod killer_tests {
    use super::*;

    /// 变异杀手（2026-09-26 第四批）：AudClaim::contains 单/多数组两形态。
    #[test]
    fn killer_aud_claim_contains() {
        assert!(AudClaim::One("pks".into()).contains("pks"));
        assert!(!AudClaim::One("pks".into()).contains("other"));
        let m = AudClaim::Many(vec!["a".into(), "b".into(), "c".into()]);
        assert!(m.contains("b"), "多数组命中");
        assert!(!m.contains("d"), "多数组未命中");
    }
}
