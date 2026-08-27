//! plan24 P0b 端到端验证：JWT/OAuth Bearer 全链路（`auth-oauth` feature 门控）。
//!
//! 链路：外部 IdP 签发的 JWT → `AccessCtx.credential`（HTTP 边界提取形态）→
//! `JwtAuthHook` 插件验签 + `__pks_identity_map` 映射 → 本地 Principal
//! （roles 从目录重读，租户以映射为准）→ RBAC 闸门按该身份求值。
//!
//! 攻击矩阵单测在 crate 内（pks-auth jwt_oauth::tests）；本文件锚定**接线语义**：
//! - feature 关 = oauth 面 None（resolve_principal 回落既有链）
//! - 插件在 HookRegistry 中挂载即生效
//! - 映射 revoked 后同一 token 立即拒绝
#![cfg(feature = "auth-oauth")]

use base64::Engine as _;
use pks_db::auth::principal_context;
use pks_db::auth::{Principal, PrincipalKind};
use pks_db::engine::PksDb;
use serde_json::json;

const TEST_PRIV_PEM: &str = include_str!("../crates/pks-auth/src/jwt_test_rsa_private.pem");
const TEST_PUB_PEM: &str = include_str!("../crates/pks-auth/src/jwt_test_rsa_public.pem");

fn set_keys() {
    pks_auth::set_jwks_keys(vec![pks_auth::JwksKey {
        kid: Some("k1".into()),
        pem: TEST_PUB_PEM.into(),
    }]);
    pks_auth::set_expected_audience(Some("pks-db-e2e".into()));
}

fn make_token(claims: serde_json::Value, kid: Option<&str>) -> String {
    let header = jsonwebtoken::Header {
        kid: kid.map(Into::into),
        ..jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256)
    };
    let enc = jsonwebtoken::EncodingKey::from_rsa_pem(TEST_PRIV_PEM.as_bytes()).unwrap();
    jsonwebtoken::encode(&header, &claims, &enc).unwrap()
}

fn valid_bearer(sub: &str) -> String {
    let now = chrono::Utc::now().timestamp();
    let claims = json!({
        "iss": "https://idp.e2e", "sub": sub,
        "aud": ["pks-db-e2e"], "exp": now + 300,
        "roles": ["super_admin"] // 恶意声明——必须被忽略
    });
    format!("Bearer {}", make_token(claims, Some("k1")))
}

/// 目录用户 + 身份映射一键注入。
fn seed(db: &PksDb, subject: &str, principal_id: &str, tenant: &str) {
    use pks_auth::{
        global_map_registry, upsert_identity_mapping, write_user_row, IdentityMapEntry, UserEntry,
    };
    // ① 目录开户（roles=["public"]，非超管——JWT 声明无法提权的回归锚）
    principal_context::scope_with_auth_sync(Some(Principal::super_admin("seed")), None, || {
        write_user_row(
            db.storage().as_ref(),
            &UserEntry {
                user_id: principal_id.into(),
                kind: "user".into(),
                roles: vec!["public".into()],
                enabled: true,
                tenant_id: tenant.into(),
                created_at: 0,
            },
        )
        .expect("seed user");
    });
    // ② 身份映射（超管 DML，写穿 __pks_identity_map + 内存注册表）
    principal_context::scope_with_auth_sync(Some(Principal::super_admin("seed")), None, || {
        upsert_identity_mapping(
            db.storage().as_ref(),
            &db.entity_graph(),
            global_map_registry().as_ref(),
            IdentityMapEntry {
                issuer: "https://idp.e2e".into(),
                subject: subject.into(),
                principal_id: principal_id.into(),
                tenant_id: tenant.into(),
                revoked: false,
                kid: "k1".into(),
            },
        )
        .expect("seed mapping");
    });
}

/// e2e 主锚：合法 token → JwtAuthHook 验签映射 → Principal 身份/租户/roles 正确，
/// 且 roles 来自本地目录（恶意 super_admin 声明无效）。
#[test]
fn jwt_hook_end_to_end_maps_token_to_local_principal() {
    let db = PksDb::open_memory().expect("db");
    seed(&db, "user-42", "alice", "acme");
    set_keys();

    let credential = valid_bearer("user-42");
    let hook = pks_engine::hooks::adapters::JwtAuthHook::new();
    let outcome = hook.authenticate_credential(&credential).expect("oauth面应介入");
    let p = outcome.expect("valid token must authenticate");
    assert_eq!(p.id, "alice");
    assert_eq!(p.tenant_id.as_deref(), Some("acme"));
    assert_eq!(p.roles, vec!["public".to_string()], "roles 必须来自本地目录");
    assert_eq!(p.kind, PrincipalKind::User);
}

/// AccessCtx 全形透传：钩子 on_access 对 Bearer 凭证记审计事件不炸（凡到即记）。
#[test]
fn access_ctx_credential_flows_through_on_access() {
    use pks_hooks::{AccessCtx, AccessResult, HookRegistry};

    let reg = std::sync::Arc::new(HookRegistry::new().with(std::sync::Arc::new(
        pks_engine::hooks::adapters::JwtAuthHook::new(),
    )));
    let ctx = AccessCtx {
        method: "POST".into(),
        path: "/dsqp".into(),
        agent_id: "api_key_user".into(),
        ip: Some("127.0.0.1".into()),
        principal_id: None,
        credential: valid_bearer("user-42"),
    };
    // 认证事件记录不 panic、不影响后续链（on_access 返回 ()）。
    reg.run_on_access(&ctx, AccessResult::Attempt);
    reg.run_on_access(&ctx, AccessResult::Success);
}

/// revoke 即时性（e2e 口径）：upsert → 有效；revoke → 同一 token 立刻拒绝。
#[test]
fn revocation_blocks_previously_valid_token_immediately() {
    use pks_auth::{global_map_registry, revoke_identity};

    let db = PksDb::open_memory().expect("db");
    seed(&db, "user-7", "bob", "");
    set_keys();
    global_map_registry().clear(); // 隔离其他用例的常驻注册表
    seed(&db, "user-7", "bob", "");

    let hook = pks_engine::hooks::adapters::JwtAuthHook::new();
    let credential = valid_bearer("user-7");
    hook.authenticate_credential(&credential)
        .expect("介入")
        .expect("未吊销应通过");

    principal_context::scope_with_auth_sync(Some(Principal::super_admin("t")), None, || {
        revoke_identity(
            db.storage().as_ref(),
            global_map_registry().as_ref(),
            "https://idp.e2e",
            "user-7",
        )
        .expect("revoke ok");
    });

    let outcome = hook.authenticate_credential(&credential).expect("介入");
    assert!(outcome.is_err(), "吊销后同一 token 必须立即被拒");
}

/// 非 JWT 凭证对 oauth 面不可见：API Key 形态的 Bearer 不触发 JWT 判定
/// （authenticate_credential 返回 None = 沉默，回落既有链）。
#[test]
fn non_jwt_bearer_is_invisible_to_oauth_face() {
    set_keys();
    let hook = pks_engine::hooks::adapters::JwtAuthHook::new();
    assert!(hook.authenticate_credential("Bearer pk_nonjwt_plain").is_none());
    assert!(hook.authenticate_credential("").is_none());
}
