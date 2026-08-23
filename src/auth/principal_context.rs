//! Principal 请求上下文 —— 把"已认证身份"沿调用链传到 storage 层
//!
//! Plan34 拆分：Principal 的 task-local（CURRENT_PRINCIPAL/scope/current）已下沉
//! `pks_common::principal_ctx`（hooks crate 依赖该机制做 HookCtx::request 自动捕获），
//! 此处 re-export 保持全库 `crate::auth::principal_context::{scope, current}` 引用零改动。
//! 本文件保留 SM9 会话新鲜度域：AuthSnapshot/CURRENT_AUTH/scope_with_auth 族
//! （引用 session 域类型与 common 的 CURRENT_PRINCIPAL）。

use std::sync::Arc;

use super::Principal;
use super::session::{FreshnessResult, OpSensitivity, SessionPolicy};

pub use pks_common::principal_ctx::{CURRENT_PRINCIPAL, current, scope};
use pks_common::principal_ctx::CURRENT_PRINCIPAL as COMMON_CURRENT_PRINCIPAL;

// ── 会话新鲜度快照 ────────────────────────────────────────────────────

/// 已认证会话的新鲜度快照（随 task 传递，供写路径前置钩子零查询判断）。
///
/// # 为什么用快照而非持有 `SessionStore`
///
/// freshness 检查（leader_dml 前置钩子）只关心"距上次完整 SM9 验签多久"，
/// 这个值在 HTTP 边界 issue/refresh 后即固定。把 `{session_id, last_auth, policy}`
/// 打成快照注入 task-local，钩子读快照算窗口即可，**无需把 `SessionStore`
/// 跨层注入到分布式后端**（SessionStore 留在 HTTP 层）。
///
/// 非 SM9 路径（API Key / 嵌入式无 auth）不设此 task-local，钩子见 `None`
/// 即放行——新鲜度是 SM9 会话的专属约束。
#[derive(Debug, Clone)]
pub struct AuthSnapshot {
    /// 会话 ID（拒绝信息里回显，便于客户端定位）
    pub session_id: String,
    /// 最近一次完整 SM9 验签时间（Unix 秒）—— issue/refresh_auth 时刷新
    pub last_auth: u64,
    /// 新鲜度策略（各敏感度窗口）
    pub policy: SessionPolicy,
}

impl AuthSnapshot {
    /// 检查给定敏感度的新鲜度（纯本地计算，不查 store）。
    ///
    /// - 窗口 `None`（如 Read）→ 永远 `Fresh`
    /// - 距上次验签超过窗口 → `Stale`（客户端需重签刷新 last_auth）
    pub fn check(&self, sensitivity: OpSensitivity, now: u64) -> FreshnessResult {
        match self.policy.window_for(sensitivity) {
            None => FreshnessResult::Fresh,
            Some(window) => {
                let since = now.saturating_sub(self.last_auth);
                if since > window {
                    FreshnessResult::Stale {
                        since_auth: since,
                        window,
                    }
                } else {
                    FreshnessResult::Fresh
                }
            }
        }
    }
}

tokio::task_local! {
    /// 当前请求的会话新鲜度快照（仅 SM9 路径设置；API Key/嵌入式为 None）
    static CURRENT_AUTH: AuthSnapshot;
}

/// 在当前 task **同时**设置 Principal + 会话新鲜度快照，执行 `f`，结束后清除。
///
/// SM9 路径的 HTTP 边界（`dispatch_sm9`）认证后调用本函数：Principal 供
/// `leader_dml` 闸门 + `dispatch_guard` 用；`AuthSnapshot` 供 freshness 前置钩子用。
/// 两者均 `None`（未认证）时直接执行 `f`，等价 [`scope`]。
pub async fn scope_with_auth<F, R>(
    principal: Option<Principal>,
    auth: Option<AuthSnapshot>,
    f: F,
) -> R
where
    F: std::future::Future<Output = R>,
{
    match (principal, auth) {
        (Some(p), Some(a)) => {
            // 嵌套 scope：外层 Principal，内层 AuthSnapshot；两个 task-local 都设上
            COMMON_CURRENT_PRINCIPAL
                .scope(Arc::new(p), CURRENT_AUTH.scope(a, f))
                .await
        }
        (Some(p), None) => COMMON_CURRENT_PRINCIPAL.scope(Arc::new(p), f).await,
        (None, Some(a)) => CURRENT_AUTH.scope(a, f).await,
        (None, None) => f.await,
    }
}

/// 【同步读取】当前 task 的会话新鲜度快照。
///
/// 供 leader_dml 前置的 freshness 钩子调用。SM9 路径才有值；
/// API Key / 嵌入式返回 `None` → 钩子放行（新鲜度非其约束）。
pub fn current_auth() -> Option<AuthSnapshot> {
    CURRENT_AUTH.try_get().ok()
}

/// 捕获当前 task 的 (Principal, AuthSnapshot) 快照，供跨 spawn 边界重建 scope。
///
/// task-local **不随 `spawn_blocking`/`spawn` 传播**（闭包跑在独立线程/任务上，
/// 无当前 task 上下文）。调用方应在 spawn 前捕获本快照，在闭包内用
/// [`scope_with_auth_sync`] 显式重建，保证闸门/RLS 读到的身份与 HTTP 边界一致。
pub fn capture() -> (Option<Principal>, Option<AuthSnapshot>) {
    (current(), current_auth())
}

/// 【同步 scope】在同步闭包内重建 Principal + AuthSnapshot 上下文。
///
/// 与 [`scope_with_auth`] 对应的同步版本：用于 `spawn_blocking` 等同步闭包。
/// 两个参数均 `None` 时直接执行（未认证路径零开销）。
pub fn scope_with_auth_sync<F, R>(
    principal: Option<Principal>,
    auth: Option<AuthSnapshot>,
    f: F,
) -> R
where
    F: FnOnce() -> R,
{
    match (principal, auth) {
        (Some(p), Some(a)) => {
            COMMON_CURRENT_PRINCIPAL.sync_scope(Arc::new(p), || CURRENT_AUTH.sync_scope(a, f))
        }
        (Some(p), None) => COMMON_CURRENT_PRINCIPAL.sync_scope(Arc::new(p), f),
        (None, Some(a)) => CURRENT_AUTH.sync_scope(a, f),
        (None, None) => f(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn scope_sets_and_clears() {
        assert!(current().is_none(), "scope 外应为 None");
        let p = Principal::super_admin("test-admin");
        let id = scope(Some(p), async {
            let cur = current().expect("scope 内应能取到");
            cur.id.clone()
        })
        .await;
        assert_eq!(id, "test-admin");
        assert!(current().is_none(), "scope 结束后应清除");
    }

    #[tokio::test]
    async fn current_outside_scope_is_none() {
        assert!(current().is_none());
    }
}
