//! 认证端点（plan31 2.1）：密码登录换会话 / 登出 / 当前身份。
//!
//! 路由挂载在 route_admin_api 的 check_auth **之前**独立拦截——login 用户
//! 没有全局 API Key，不能过 /api/* 统一鉴权门（http.rs 接线点见路由注释）。
//!
//! 安全设计（上帝视角评审 🔴 修复项）：
//! - **等时防用户名枚举**：未知用户对固定 dummy PHC 照跑一次 argon2 verify，
//!   抹平"用户存在与否"的响应时间差。
//! - **限流**：调用方（路由层）传 limiter.check 结果——本模块不管限流策略。
//! - **访问记录**：失败也 record_access（暴力破解信号入访问记录线）。
//! - **登录失败恒定提示**：不区分"用户不存在/密码错误"。
//! - argon2 verify 阻塞 ~几十 ms——路由层用 spawn_blocking 包裹本模块的
//!   verify 调用（HTTP worker 不被卡）。
//!
//! 会话语义：复用 SessionStore（与 SM9 面同一注册表/同一 `X-PKS-Session`
//! 头）；Principal 的 roles/enabled 每请求经 session_principal() 实时刷新
//! （禁用/改角色即时生效——见 http_security）。

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};

use crate::auth::principal_context;
use crate::auth::session::SessionStore;
use crate::auth::user_registry;
use crate::mcp::admin::{err, ok};
use crate::mcp::http_helpers::json_response;

type BoxRes = Result<Response<Full<Bytes>>, hyper::Error>;

/// 未知用户/坏密码的统一响应（不泄漏用户存在性）。
fn invalid_credentials() -> Response<Full<Bytes>> {
    json_response(StatusCode::UNAUTHORIZED, &err("invalid credentials"))
}

/// POST /api/auth/login {user_id, password}
///
/// 已在 spawn_blocking 里调用（argon2 阻塞）。`record_failure` 由路由层
/// 提供（访问记录线的归属在 HTTP 边界）。
pub fn login_blocking(
    user_id: &str,
    password: &str,
    store: &SessionStore,
    record_failure: Option<&dyn Fn(&str)>,
) -> BoxRes {
    let reg = user_registry::global();

    let principal = reg.verify_password(user_id, password);
    let Some(principal) = principal else {
        // 等时：未知用户/密码错误都已经在 verify_password 内消耗了
        // argon2 轮次？——不完全：verify_password 对"无任何 password 凭证"
        // 的用户直接返回 None（没跑 argon2）。这里补跑 dummy PHC 抹平时间差。
        let _ = user_registry::verify_phc(password, user_registry::dummy_phc());
        if let Some(f) = record_failure {
            f(user_id);
        }
        return Ok(invalid_credentials());
    };

    let session = store.issue(principal);
    Ok(json_response(
        StatusCode::OK,
        &ok(serde_json::json!({
            // token 即 session.id；客户端后续带 X-PKS-Session 头
            "token": session.id,
            "expires_at": session.expires_at,
            "principal": {
                "id": session.principal.id,
                "kind": format!("{}", session.principal.kind),
                "roles": session.principal.roles,
                "tenant_id": session.principal.tenant_id,
            },
        })),
    ))
}

/// POST /api/auth/logout
///
/// 会话 id 从 `X-PKS-Session` 头取（存在则吊销；幂等——不存在也返回成功，
/// 不泄漏会话存在性）。
pub fn logout(store: &SessionStore, session_id: Option<&str>) -> BoxRes {
    if let Some(sid) = session_id {
        store.invalidate(sid);
    }
    Ok(json_response(
        StatusCode::OK,
        &ok(serde_json::json!({ "logged_out": true })),
    ))
}

/// GET /api/auth/me
///
/// 当前请求身份（经路由层已解析的 principal）：id/kind/roles/tenant_id。
/// 认证来源也一并报告（api_key / session / sm9 / anonymous），便于前端
/// 显示当前登录态。
pub fn me(auth_source: &str) -> BoxRes {
    match principal_context::current() {
        Some(p) => Ok(json_response(
            StatusCode::OK,
            &ok(serde_json::json!({
                "authenticated": true,
                "auth_source": auth_source,
                "principal": {
                    "id": p.id,
                    "kind": format!("{}", p.kind),
                    "roles": p.roles,
                    "tenant_id": p.tenant_id,
                    "enabled": p.enabled,
                },
            })),
        )),
        None => Ok(json_response(
            StatusCode::OK,
            &ok(serde_json::json!({
                "authenticated": false,
                "auth_source": auth_source,
                "principal": serde_json::Value::Null,
            })),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::principal_context;
    use serial_test::serial;

    /// 等时路径：未知用户走 dummy PHC 不 panic、返回 401 统一响应。
    #[test]
    fn login_unknown_user_unified_401() {
        let store = SessionStore::default();
        let res = login_blocking("nobody", "whatever", &store, None).expect("resp");
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    /// 已知用户 + 正确密码 → 签发会话；错误密码 → 401。
    ///
    /// #[serial]：本测试 attach_storage + reload 进程级全局 user registry，
    /// 与其他触碰 global() 的测试并行会互踩（R17 矩阵脚本 --test-threads=2
    /// 实测 alice 被并发 reload 冲掉 → 401 假红），必须串行。
    #[test]
    #[serial]
    fn login_roundtrip() {
        let db = crate::engine::PksDb::open_memory().expect("db");
        user_registry::ensure_user_tables(db.storage().as_ref(), &db.entity_graph())
            .expect("ensure");
        user_registry::write_user_row(
            db.storage().as_ref(),
            &user_registry::UserEntry {
                user_id: "alice".into(),
                kind: "user".into(),
                roles: vec!["read_only".into()],
                enabled: true,
                tenant_id: String::new(),
                created_at: 0,
            },
        )
        .expect("write");
        user_registry::create_password_credential(
            db.storage().as_ref(),
            "alice",
            "pw-secret-123",
            0,
        )
        .expect("cred");

        let reg = user_registry::global();
        reg.attach_storage(db.storage());
        reg.reload_from_storage().expect("reload");

        let store = SessionStore::default();
        let res = login_blocking("alice", "pw-secret-123", &store, None).expect("resp");
        assert_eq!(res.status(), StatusCode::OK);

        let res = login_blocking("alice", "wrong", &store, None).expect("resp");
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

        // 禁用即时生效：write_user_row 已 bump epoch，登录直接被拒
        user_registry::write_user_row(
            db.storage().as_ref(),
            &user_registry::UserEntry {
                user_id: "alice".into(),
                kind: "user".into(),
                roles: vec![],
                enabled: false,
                tenant_id: String::new(),
                created_at: 0,
            },
        )
        .expect("disable");
        let res = login_blocking("alice", "pw-secret-123", &store, None).expect("resp");
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    /// me：task-local principal 存在/不存在两态。
    #[test]
    fn me_reports_current_principal() {
        let res = me("test").expect("resp");
        assert_eq!(res.status(), StatusCode::OK);

        let _g = crate::auth::scope_principal(
            Some(crate::auth::Principal::super_admin("root")),
            async {
                let res = me("test").expect("resp");
                assert_eq!(res.status(), StatusCode::OK);
                async {}.await
            },
        );
    }
}
