//! 用户与凭证管理 Admin API（plan31 2.1）。
//!
//! 路由（挂 `route_admin_api`，统一过 check_auth + admin_gate B 类门）：
//! - `GET    /api/users`                      列表（含凭证数；不含凭证明细/hash）
//! - `POST   /api/users`                      创建（user_id/kind/roles/tenant_id）
//! - `DELETE /api/users/{id}`                 删除（连带吊销凭证 + 踢会话；confirm）
//! - `POST   /api/users/{id}/credentials`     发凭证（api_key 一次性明文 / password）
//! - `DELETE /api/users/{id}/credentials/{cid}`（吊销 + 踢会话；confirm）
//! - `PUT    /api/users/{id}`                 改角色/enabled（改后踢会话——
//!        会话刷新语义：下次请求用新角色重新登录，防旧权限滞留）
//!
//! 写路径经 [`super::auth_changes`]：集群多节点投 Raft 复制，单节点本地直写。
//! 所有变更入审计线（fail-open，`record_config_change` 同款归属：admin 路径
//! 不在 PksHook 挂载点覆盖范围）。
//!
//! 消息政策：英文源码串 + i18n（对齐 sessions.rs 风格）。

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};

use crate::auth::principal_context;
use crate::auth::user_registry::{self, UserEntry};
use crate::engine::PksDb;
use crate::mcp::admin::auth_changes::{self, ApplyPath};
use crate::mcp::admin::{err, ok};
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

type BoxRes = Result<Response<Full<Bytes>>, hyper::Error>;

// ── 变更执行器：Raft / 本地双路径统一收口 ─────────────────────────────

/// 变更描述（审计 + 双路径执行）。
struct AuthChange<'a> {
    /// 审计动作名（"create_user" / "grant_credential" …）
    action: &'a str,
    /// 审计 changes 数组 [{field, old_value, new_value}]
    changes: serde_json::Value,
    /// Raft 路径的 DML/ACL entries（ApplyPath::Raft 时投递）
    entries: Vec<crate::storage::wal::WalEntry>,
    /// 本地路径执行体（ApplyPath::Local 时调用）
    local: Box<dyn FnOnce() -> crate::error::PksResult<serde_json::Value> + Send>,
}

/// 执行一条用户/凭证变更：先判路径再执行；任何路径成功都写审计。
fn apply_change(db: &PksDb, ch: AuthChange<'_>) -> BoxRes {
    let operator = principal_context::current()
        .map(|p| p.id)
        .unwrap_or_else(|| "unknown".into());

    let result = match auth_changes::submit(db, ch.entries) {
        Ok(ApplyPath::Raft) => Ok(serde_json::json!({ "replicated": true })),
        Ok(ApplyPath::Local { reason }) => {
            tracing::debug!(reason, action = ch.action, "auth change applied locally");
            (ch.local)()
        }
        Err(e) => Err(e),
    };

    // 审计（fail-open）：失败也记录（result=failed+原因）。
    let result_str_storage;
    let audit_result: &str = match &result {
        Ok(_) => "success",
        Err(e) => {
            // 错误消息入审计——截断防脏数据
            let msg = e.to_string();
            let short: String = msg.chars().take(200).collect();
            result_str_storage = format!("failed: {short}");
            &result_str_storage
        }
    };
    let _ =
        db.executor
            .audit_manager
            .record_config_change(&operator, ch.changes, audit_result, None);

    match result {
        Ok(data) => Ok(json_response(StatusCode::OK, &ok(data))),
        Err(e) => Ok(json_response(StatusCode::BAD_REQUEST, &err(&e.to_string()))),
    }
}

// ── 列表/详情 ─────────────────────────────────────────────────────────

// ===== 模块拆分（2026-09-26，自原 721 行单文件按 handler 族拆出）=====
// 用户 CRUD（list/create/update/delete + apply_change）
mod user_handlers;
// 凭证 CRUD（create/delete/list credential）
mod cred_handlers;
// 请求体工具（read_json_body/req_str/str_array/is_confirmed）
mod body_utils;

pub use cred_handlers::*;
pub use user_handlers::*;
pub(crate) use body_utils::*;
