//! jwt_oauth 单元测试（自 jwt_oauth.rs 内嵌 mod tests 平移，第二十四拆）。

use super::*;
use crate::user_registry::{RegistryData, UserEntry};
use serde_json::json;
use std::sync::{Mutex, MutexGuard};

/// 本模块测试共享进程级全局单例（JWKS / audience / 映射注册表 / 用户目录），
/// 并行跑会互相污染（如清空密钥的 fail-closed 用例撞上灌密钥的 setup）。
/// 经此锁串行：guard 挂在测试栈上，测试结束自动释放。
static TEST_LOCK: Mutex<()> = Mutex::new(());

/// RS256 test key pair（一次性生成的测试向量，仅供单测；生产密钥走
/// set_jwks_keys 注入）。
const TEST_PRIV_PEM: &str = include_str!("../jwt_test_rsa_private.pem");
const TEST_PUB_PEM: &str = include_str!("../jwt_test_rsa_public.pem");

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

/// 初始化测试环境并返回锁 guard（挂在测试栈上，测试结束自动释放，串行化本模块全部测试）。
fn setup() -> MutexGuard<'static, ()> {
    let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_jwks_keys(vec![JwksKey {
        kid: Some("k1".into()),
        pem: TEST_PUB_PEM.into(),
    }]);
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
    guard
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
    let _guard = setup();
    let p = authenticate_bearer(&make_token(now_claims(), Some("k1"))).expect("should auth");
    assert_eq!(p.id, "alice");
    // 租户以映射表为准（覆盖目录默认值 acme-dir）
    assert_eq!(p.tenant_id.as_deref(), Some("acme"));
    // roles 来自本地目录：注入的 super_admin 声明不得出现。
    assert_eq!(p.roles, vec!["public".to_string()]);
}

#[test]
fn alg_none_downgrade_rejected() {
    let _guard = setup();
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
    let _guard = setup();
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
    let _guard = setup();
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
    let _guard = setup();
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
    let _guard = setup();
    global_map_registry().revoke("https://idp.example", "user-42");
    assert!(matches!(
        authenticate_bearer(&make_token(now_claims(), Some("k1"))),
        Err(JwtAuthError::Revoked)
    ));
}

#[test]
fn wrong_kid_rejected() {
    let _guard = setup();
    assert!(matches!(
        authenticate_bearer(&make_token(now_claims(), Some("rogue-kid"))),
        Err(JwtAuthError::InvalidToken)
    ));
}

#[test]
fn no_keys_configured_fails_closed() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_jwks_keys(vec![]);
    assert!(matches!(
        authenticate_bearer(&make_token(now_claims(), None)),
        Err(JwtAuthError::NotConfigured)
    ));
}

/// 变异杀手（2026-09-26，mutants 出账 authenticate_bearer 9 幸存者）：
/// 错误分类与密钥选择此前未覆盖——nbf 未来 token 必须归 Expired（Immature
/// 同类合并）、错误 kid 拒绝（InvalidToken）、无 kid 单钥部署 fallback。
#[test]
fn killer_nbf_future_token_classified_expired() {
    let _guard = setup();
    let now = chrono::Utc::now().timestamp();
    let immature = json!({
        "iss": "https://idp.example", "sub": "user-42",
        "aud": ["pks-db-test"], "exp": now + 600, "nbf": now + 300
    });
    let r = authenticate_bearer(&make_token(immature, Some("k1")));
    assert!(
        matches!(r, Err(JwtAuthError::Expired)),
        "ImmatureSignature 必须与 Expired 同类: {r:?}"
    );
}

#[test]
fn killer_wrong_kid_rejected_as_invalid() {
    let _guard = setup();
    let r = authenticate_bearer(&make_token(now_claims(), Some("no-such-kid")));
    assert!(
        matches!(r, Err(JwtAuthError::InvalidToken)),
        "错误 kid → InvalidToken: {r:?}"
    );
}

#[test]
fn killer_missing_kid_single_key_fallback() {
    let _guard = setup();
    // 无 kid token：单密钥部署可定位 → 走通验签 + 映射
    let p = authenticate_bearer(&make_token(now_claims(), None)).expect("单钥 fallback 应通");
    assert_eq!(p.id, "alice");
}

/// 终批补刀（2026-09-26）：kind 映射——目录 kind="service" → ServiceAccount；
/// 未知 kind 回落 User（authenticate_bearer 的 match 臂）。
#[test]
fn killer_kind_mapping_service_and_fallback() {
    let _guard = setup();
    // 改目录：alice 的 kind 换 service
    let mut data = crate::user_registry::RegistryData::default();
    data.users.insert("alice".to_string(), crate::user_registry::UserEntry {
        user_id: "alice".into(),
        kind: "service".into(),
        roles: vec!["public".into()],
        enabled: true,
        tenant_id: "acme-dir".into(),
        created_at: 0,
    });
    crate::user_registry::global().set_data_for_test(data);
    let p = authenticate_bearer(&make_token(now_claims(), Some("k1"))).expect("should auth");
    assert!(matches!(p.kind, crate::PrincipalKind::ServiceAccount), "service 映射");

    // 未知 kind → User 回落
    let mut data2 = crate::user_registry::RegistryData::default();
    data2.users.insert("alice".to_string(), crate::user_registry::UserEntry {
        user_id: "alice".into(),
        kind: "robot".into(),
        roles: vec!["public".into()],
        enabled: true,
        tenant_id: "acme-dir".into(),
        created_at: 0,
    });
    crate::user_registry::global().set_data_for_test(data2);
    let p2 = authenticate_bearer(&make_token(now_claims(), Some("k1"))).expect("should auth");
    assert!(matches!(p2.kind, crate::PrincipalKind::User), "未知 kind 回落 User");
}
