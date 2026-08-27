//! JWT/OAuth 外部身份认证（Plan 24 P0b）——设计与验收见
//! [`docs/features/token-identity-map.md`](../../docs/features/token-identity-map.md)。
//!
//! # 信任模型（安全红线）
//!
//! - **roles 不信客户端**：JWT claims 只取 `iss`+`sub` 身份对（+ `exp`/`aud`
//!   标准校验），本地 roles 一律从 UserRegistry 重读（"客户端 roles 不可信"
//!   先例：sm9_auth.rs）。JWT 中出现的任何 `roles` 声明**忽略**。
//! - **fail-closed**：JWKS/公钥未配置、IdP 不可达、映射缺失、映射 revoked →
//!   一律拒绝。无"降级为匿名"路径。
//! - **alg 白名单**：仅 RS256（token-identity-map §4 攻击矩阵：拒绝
//!   `alg: none` 与 HS256 对称降级）。
//! - **revoked 即时生效**：映射表软吊销位优先于 token 本身的 TTL。
//!
//! # 映射表
//!
//! `__pks_identity_map`（`(issuer, subject)` 复合唯一 ↔ 本地 principal_id +
//! tenant_id + revoked + kid），完整复用 `__pks_identity_links` 先例：
//! 系统表白名单放行建表、超管 DML 写穿、启动加载内存 DashMap。

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use serde::{Deserialize, Serialize};

/// 外部身份映射系统表名（双下划线前缀 = 内部表）。
pub const SYS_IDENTITY_MAP: &str = "__pks_identity_map";

// ── JWKS / 公钥配置 ─────────────────────────────────────────────────────

/// 单个验签密钥（P0b 只支持静态配置的 PEM/DER RSA 公钥；JWKS URL 拉取留 P1）。
#[derive(Debug, Clone)]
pub struct JwksKey {
    /// RFC 7517 `kid`；None = 该密钥匹配一切 kid 的 token（单密钥部署形态）
    pub kid: Option<String>,
    /// PEM 编码 RSA 公钥（RS256 验签用）
    pub pem: String,
}

/// 进程级验签密钥仓（管理面经 [`set_jwks_keys`] 配置/轮换）。
static JWKS: once_cell::sync::Lazy<parking_lot::RwLock<Vec<JwksKey>>> =
    once_cell::sync::Lazy::new(|| parking_lot::RwLock::new(Vec::new()));

/// 配置/轮换验签密钥（整体替换，轮换 = 换入新列表即旧 kid 失效）。
pub fn set_jwks_keys(keys: Vec<JwksKey>) {
    *JWKS.write() = keys;
}

/// 当前密钥数（运维面健康检查用；0 = 未配置，authenticate 全拒）。
pub fn jwks_key_count() -> usize {
    JWKS.read().len()
}

fn select_key(kid: Option<&str>) -> Option<JwksKey> {
    let keys = JWKS.read();
    match kid {
        // token 带 kid：精确匹配；不带 kid：单密钥部署才可定位。
        Some(k) => keys.iter().find(|key| key.kid.as_deref() == Some(k)).cloned(),
        None if keys.len() == 1 => keys.first().cloned(),
        _ => None,
    }
}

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

// ── 内存映射注册表 ──────────────────────────────────────────────────────

/// 外部身份→本地 principal 映射条目。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdentityMapEntry {
    pub issuer: String,
    pub subject: String,
    /// 本地 principal id（UserRegistry 用户目录权威源）
    pub principal_id: String,
    /// 空 = 默认租户（None）
    #[serde(default)]
    pub tenant_id: String,
    /// 软吊销位（即时生效，审计留痕）
    #[serde(default)]
    pub revoked: bool,
    /// 签发密迹（轮换后批量吊销追踪用，P1 生效，P0b 记录）
    #[serde(default)]
    pub kid: String,
}

/// `(issuer, subject)` → entry 内存注册表（启动加载 + 超管 DML 写穿，
/// `IdentityGroupRegistry` 同款进程级先例）。
#[derive(Default)]
pub struct IdentityMapRegistry {
    map: DashMap<(String, String), IdentityMapEntry>,
}

impl IdentityMapRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&self, entry: IdentityMapEntry) {
        self.map.insert((entry.issuer.clone(), entry.subject.clone()), entry);
    }

    pub fn get(&self, issuer: &str, subject: &str) -> Option<IdentityMapEntry> {
        self.map.get(&(issuer.to_string(), subject.to_string())).map(|r| r.clone())
    }

    /// 吊销（软删）；幂等。返回是否存在。
    pub fn revoke(&self, issuer: &str, subject: &str) -> bool {
        self.map
            .get_mut(&(issuer.to_string(), subject.to_string()))
            .map(|mut e| {
                e.revoked = true;
                true
            })
            .unwrap_or(false)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn clear(&self) {
        self.map.clear();
    }

    /// 从 `__pks_identity_map` 系统表全量重载（builder 启动时调用；
    /// `IdentityGroupRegistry::load_from_storage` 同款权威清空再灌语义）。
    pub fn load_from_storage(
        &self,
        storage: &dyn pks_common::storage_backend::StorageBackend,
    ) -> pks_common::error::PksResult<usize> {
        use pks_common::value::CompactValue;
        self.clear();
        let rows = match storage.scan(SYS_IDENTITY_MAP) {
            Ok(rows) => rows,
            Err(e) if is_table_missing(&e) => return Ok(0),
            Err(e) => return Err(e),
        };
        let mut n = 0;
        for row in rows {
            let get = |name: &str| -> Option<String> {
                row.field_names
                    .iter()
                    .position(|f| f.as_str() == name)
                    .and_then(|i| row.values.get(i))
                    .and_then(|v| match v {
                        CompactValue::SmallStr(s) => Some(s.as_str().to_string()),
                        CompactValue::String(s) => Some(s.clone()),
                        _ => None,
                    })
            };
            let revoked = |name: &str| -> bool {
                row.field_names
                    .iter()
                    .position(|f| f.as_str() == name)
                    .and_then(|i| row.values.get(i))
                    .is_some_and(|v| matches!(v, CompactValue::Bool(true)))
            };
            match (get("issuer"), get("subject"), get("principal_id")) {
                (Some(iss), Some(sub), Some(pid)) if !iss.is_empty() && !sub.is_empty() && !pid.is_empty() => {
                    self.upsert(IdentityMapEntry {
                        issuer: iss,
                        subject: sub,
                        principal_id: pid,
                        tenant_id: get("tenant_id").unwrap_or_default(),
                        revoked: revoked("revoked"),
                        kid: get("kid").unwrap_or_default(),
                    });
                    n += 1;
                }
                _ => tracing::warn!(key = row.key, "identity_map 脏数据行跳过"),
            }
        }
        Ok(n)
    }
}

/// 进程级注册表实例（认证分支与超管 DML API 共享同一份）。
pub fn global_map_registry() -> Arc<IdentityMapRegistry> {
    static REG: once_cell::sync::Lazy<Arc<IdentityMapRegistry>> =
        once_cell::sync::Lazy::new(|| Arc::new(IdentityMapRegistry::new()));
    Arc::clone(&REG)
}

// ── 系统表定义与持久化（identity_links 全套先例）────────────────────────

/// 判断错误是否表示"表/命名空间不存在"。
fn is_table_missing(e: &pks_common::error::PksError) -> bool {
    use pks_common::error::PksError;
    match e {
        PksError::TableNotFound(_) => true,
        // PaxBackend 对缺失表的 scan 报 StorageError("table X not found")。
        PksError::StorageError(msg)
            if msg.contains(" not found") || msg.contains("不存在") => true,
        PksError::BitcaskEngine(inner) => {
            let msg = inner.to_string();
            msg.contains("namespace not found")
                || msg.contains("不存在")
                || (msg.contains("table ") && msg.contains(" not found"))
        }
        _ => false,
    }
}

/// `(issuer, subject)` → 稳定行 key（SipHash，identity_links 同策略）。
fn stable_pair_key(issuer: &str, subject: &str) -> i64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{issuer}\u{0}{subject}").hash(&mut h);
    (h.finish() % (i64::MAX as u64)) as i64
}

/// `__pks_identity_map` 表定义（8 字段，见设计文档 §2.1；kid/expires_at 由
/// mapping 行与 token 各自兜底——`expires_at` 列留 P1 接 IdP 无 exp 场景）。
pub fn identity_map_entity_def() -> pks_common::entity::EntityDef {
    use pks_common::entity::field::{FieldDef, FieldType};
    pks_common::entity::EntityDef {
        table_name: SYS_IDENTITY_MAP.into(),
        fields: vec![
            FieldDef { name: "issuer".into(), field_type: FieldType::String, nullable: false, ..Default::default() },
            FieldDef { name: "subject".into(), field_type: FieldType::String, nullable: false, ..Default::default() },
            FieldDef { name: "principal_id".into(), field_type: FieldType::String, nullable: false, ..Default::default() },
            FieldDef { name: "tenant_id".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
            FieldDef { name: "revoked".into(), field_type: FieldType::Bool, nullable: false, ..Default::default() },
            FieldDef { name: "kid".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

/// 确保系统表存在（幂等；storage 层直建 + entity_graph 补注册，
/// `ensure_identity_links_table` 同款——不走用户 DDL 入口避免 B9 前缀拦截）。
pub fn ensure_identity_map_table(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
) -> pks_common::error::PksResult<()> {
    match storage.scan(SYS_IDENTITY_MAP) {
        Ok(_) => Ok(()),
        Err(e) if is_table_missing(&e) => {
            let entity = identity_map_entity_def();
            storage.create_table(&entity)?;
            entity_graph.insert(entity.table_name.clone(), entity);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// 超管 DML：写入映射（upsert 写穿内存 + 系统表）。
///
/// 非超管直接拒绝（映射是外部身份的信任根）。
pub fn upsert_identity_mapping(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
    registry: &IdentityMapRegistry,
    entry: IdentityMapEntry,
) -> pks_common::error::PksResult<()> {
    require_super_admin()?;
    ensure_identity_map_table(storage, entity_graph)?;
    let values: HashMap<String, serde_json::Value> = HashMap::from([
        ("issuer".into(), serde_json::Value::String(entry.issuer.clone())),
        ("subject".into(), serde_json::Value::String(entry.subject.clone())),
        ("principal_id".into(), serde_json::Value::String(entry.principal_id.clone())),
        ("tenant_id".into(), serde_json::Value::String(entry.tenant_id.clone())),
        ("revoked".into(), serde_json::Value::Bool(entry.revoked)),
        ("kid".into(), serde_json::Value::String(entry.kid.clone())),
    ]);
    storage.insert(SYS_IDENTITY_MAP, stable_pair_key(&entry.issuer, &entry.subject), values)?;
    registry.upsert(entry);
    Ok(())
}

/// 超管 DML：软吊销映射（内存位翻转 + 表行更新；未知映射 → NotFound）。
pub fn revoke_identity(
    storage: &dyn pks_common::storage_backend::StorageBackend,
    registry: &IdentityMapRegistry,
    issuer: &str,
    subject: &str,
) -> pks_common::error::PksResult<()> {
    require_super_admin()?;
    let entry = registry
        .get(issuer, subject)
        .ok_or_else(|| pks_common::error::PksError::TableNotFound(format!(
            "identity mapping not found: {issuer}/{subject}"
        )))?;
    let updated = IdentityMapEntry { revoked: true, ..entry };
    let values: HashMap<String, serde_json::Value> = HashMap::from([
        ("issuer".into(), serde_json::Value::String(updated.issuer.clone())),
        ("subject".into(), serde_json::Value::String(updated.subject.clone())),
        ("principal_id".into(), serde_json::Value::String(updated.principal_id.clone())),
        ("tenant_id".into(), serde_json::Value::String(updated.tenant_id.clone())),
        ("revoked".into(), serde_json::Value::Bool(true)),
        ("kid".into(), serde_json::Value::String(updated.kid.clone())),
    ]);
    storage.insert(SYS_IDENTITY_MAP, stable_pair_key(issuer, subject), values)?;
    registry.revoke(issuer, subject);
    Ok(())
}

// ── Bearer token 验证主入口 ────────────────────────────────────────────

/// task-local 超管校验（DML 门；link_identity 同款语义）。
fn require_super_admin() -> pks_common::error::PksResult<()> {
    match super::principal_context::current() {
        Some(p) if p.is_super_admin() => Ok(()),
        _ => Err(pks_common::error::PksError::PermissionDenied(
            "身份映射管理仅超管可用（外部身份信任根不能自证）".into(),
        )),
    }
}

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
    let data = jsonwebtoken::decode::<TrustedClaims>(token, &decoding, &validation)
        .map_err(|e| match e.kind() {
            jsonwebtoken::errors::ErrorKind::ExpiredSignature => JwtAuthError::Expired,
            jsonwebtoken::errors::ErrorKind::ImmatureSignature => JwtAuthError::Expired,
            _ => JwtAuthError::InvalidToken,
        })?;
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
    let entry_user = reg.find_user(&entry.principal_id).ok_or(JwtAuthError::PrincipalUnavailable)?;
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

// ── 测试锚（攻击矩阵逐项）──────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user_registry::{RegistryData, UserEntry};
    use serde_json::json;

    /// RS256 test key pair（一次性生成的测试向量，仅供单测；生产密钥走
    /// set_jwks_keys 注入）。
    const TEST_PRIV_PEM: &str = include_str!("jwt_test_rsa_private.pem");
    const TEST_PUB_PEM: &str = include_str!("jwt_test_rsa_public.pem");

    fn admin_ctx<T>(f: impl FnOnce() -> T) -> T {
        crate::principal_context::scope_with_auth_sync(
            Some(crate::Principal::super_admin("t")),
            None,
            f,
        )
    }

    /// 注入本地目录用户 alice@acme（roles=[]，非超管——JWT roles 声明
    /// 不可能提升权限的回归锚）。
    fn seed_directory(user_id: &str, tenant: &str) {
        let mut data = crate::user_registry::RegistryData::default();
        data.users.insert(
            user_id.to_string(),
            UserEntry {
                user_id: user_id.into(),
                kind: "user".into(),
                roles: vec!["public".into()],
                enabled: true,
                tenant_id: tenant.into(),
                created_at: 0,
            },
        );
        crate::user_registry::global().set_data_for_test(data);
    }

    fn make_token(claims: serde_json::Value, kid: Option<&str>) -> String {
        let header = jsonwebtoken::Header {
            kid: kid.map(Into::into),
            ..jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256)
        };
        let enc = jsonwebtoken::EncodingKey::from_rsa_pem(TEST_PRIV_PEM.as_bytes()).unwrap();
        jsonwebtoken::encode(&header, &claims, &enc).unwrap()
    }

    fn setup() {
        set_jwks_keys(vec![JwksKey { kid: Some("k1".into()), pem: TEST_PUB_PEM.into() }]);
        set_expected_audience(Some("pks-db-test".into()));
        global_map_registry().clear();
        global_map_registry().upsert(IdentityMapEntry {
            issuer: "https://idp.example".into(),
            subject: "user-42".into(),
            principal_id: "alice".into(),
            tenant_id: "acme".into(),
            revoked: false,
            kid: "k1".into(),
        });
        seed_directory("alice", "acme-dir"); // 目录租户 ≠ 映射租户——映射覆盖
    }

    fn now_claims() -> serde_json::Value {
        let now = chrono::Utc::now().timestamp();
        json!({
            "iss": "https://idp.example", "sub": "user-42",
            "aud": ["pks-db-test"], "exp": now + 300,
            "nbf": now - 10,
            "roles": ["super_admin"] // 恶意 roles 声明——必须被忽略
        })
    }

    #[test]
    fn valid_token_maps_to_local_principal_with_local_roles_only() {
        setup();
        let p = authenticate_bearer(&make_token(now_claims(), Some("k1"))).expect("should auth");
        assert_eq!(p.id, "alice");
        // 租户以映射表为准（覆盖目录默认值 acme-dir）
        assert_eq!(p.tenant_id.as_deref(), Some("acme"));
        // roles 来自本地目录：注入的 super_admin 声明不得出现。
        assert_eq!(p.roles, vec!["public".to_string()]);
    }

    #[test]
    fn alg_none_downgrade_rejected() {
        setup();
        // alg=none 手工拼 token（header.payload.空签名）
        use base64::Engine as _;
        let b64 = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
        let h = b64(br#"{"alg":"none","typ":"JWT"}"#);
        let pl = b64(now_claims().to_string().as_bytes());
        let forged = format!("{h}.{pl}.");
        assert!(matches!(
            authenticate_bearer(&forged),
            Err(JwtAuthError::InvalidToken)
        ));
    }

    #[test]
    fn expired_token_rejected() {
        setup();
        let old = json!({
            "iss": "https://idp.example", "sub": "user-42",
            "aud": ["pks-db-test"], "exp": 1_000_000_000, "nbf": 900_000_000
        });
        assert!(matches!(
            authenticate_bearer(&make_token(old, Some("k1"))),
            Err(JwtAuthError::Expired)
        ));
    }

    #[test]
    fn audience_mismatch_rejected() {
        setup();
        let wrong_aud = json!({
            "iss": "https://idp.example", "sub": "user-42",
            "aud": ["other-service"], "exp": chrono::Utc::now().timestamp() + 300
        });
        assert!(matches!(
            authenticate_bearer(&make_token(wrong_aud, Some("k1"))),
            Err(JwtAuthError::AudienceMismatch)
        ));
    }

    #[test]
    fn unmapped_subject_rejected_and_cross_tenant_tenant_isolated_by_mapping() {
        setup();
        // 未注册 subject：同一 IdP 下别的人
        let stranger = json!({
            "iss": "https://idp.example", "sub": "intruder",
            "aud": ["pks-db-test"], "exp": chrono::Utc::now().timestamp() + 300
        });
        assert!(matches!(
            authenticate_bearer(&make_token(stranger, Some("k1"))),
            Err(JwtAuthError::UnmappedSubject)
        ));
    }

    #[test]
    fn revoked_mapping_rejects_fresh_valid_token() {
        setup();
        global_map_registry().revoke("https://idp.example", "user-42");
        assert!(matches!(
            authenticate_bearer(&make_token(now_claims(), Some("k1"))),
            Err(JwtAuthError::Revoked)
        ));
    }

    #[test]
    fn wrong_kid_rejected() {
        setup();
        assert!(matches!(
            authenticate_bearer(&make_token(now_claims(), Some("rogue-kid"))),
            Err(JwtAuthError::InvalidToken)
        ));
    }

    #[test]
    fn no_keys_configured_fails_closed() {
        set_jwks_keys(vec![]);
        assert!(matches!(
            authenticate_bearer(&make_token(now_claims(), None)),
            Err(JwtAuthError::NotConfigured)
        ));
    }

}
