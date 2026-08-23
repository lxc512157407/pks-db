//! Principal 请求上下文（task-local）—— Plan34：自 src/auth/principal_context.rs 下沉
//!
//! # 解决的问题（缺口 A）
//!
//! `leader_dml(op_type, table, key, values)` 与 `StorageBackend::insert_binary`
//! 都没有 Principal 参数。但 WAL 层闸门（leader_dml 前置钩子）需要知道"谁在写"。
//!
//! 方案：HTTP 边界认证后，把 Principal 存进**请求上下文**（task-local），
//! 沿调用链自动传递。`leader_dml` 从上下文读取，**签名零改动**。
//! （HookCtx::request 也在此自动捕获——Plan34 pks-hooks crate 依赖此机制。）
//!
//! # 为什么用 task-local 而非 thread_local!
//!
//! PKS-DB 有异步路径（`execute_async` / `spawn_blocking`），`thread_local!` 跨 `.await`
//! 或线程切换会丢失。`tokio::task_local!` 随任务自动传递，安全。
//!
//! # 嵌入式无 auth 场景
//!
//! 未设置上下文时 `current()` 返回 `None` → leader_dml 闸门按"匿名/未认证"处理
//! （由授权策略决定：嵌入式约定无 auth 放行，网络部署拒绝）。
//!
//! 下沉拆分（Plan34）：本文件只含 Principal 的 task-local（CURRENT_PRINCIPAL）；
//! SM9 会话新鲜度快照（AuthSnapshot/CURRENT_AUTH/scope_with_auth 族）是
//! session 域机制，留在 auth::principal_context（引用本 crate 的 CURRENT_PRINCIPAL）。

use std::sync::Arc;

use crate::principal::Principal;

tokio::task_local! {
    /// 当前请求的已验证 Principal（随 task 自动传递）
    pub static CURRENT_PRINCIPAL: Arc<Principal>;
}

/// 在当前 task 设置 Principal，执行 `f`，结束后自动清除。
///
/// 调用点：HTTP/gRPC 边界（认证后）、executor.execute_dispatch 入口。
/// 嵌入式宿主也可直接调用以注入身份。
///
/// `principal = None` 时直接执行 `f`（不设置 task-local），适合未认证请求。
pub async fn scope<F, R>(principal: Option<Principal>, f: F) -> R
where
    F: std::future::Future<Output = R>,
{
    match principal {
        Some(p) => CURRENT_PRINCIPAL.scope(Arc::new(p), f).await,
        None => f.await,
    }
}

/// 【同步读取】用于非 async 调用链（leader_dml 本身是同步的读取侧）。
///
/// 在 task_local 已 scope 的 async 任务内，可同步读取当前 Principal。
/// 未设置（纯嵌入式 / 非 async 上下文）返回 `None`。
pub fn current() -> Option<Principal> {
    CURRENT_PRINCIPAL.try_get().ok().map(|arc| (*arc).clone()) // Arc<Principal> → Principal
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
