//! 权限系统：统一身份认证（AuthN）+ 授权（AuthZ）
//!
//! 设计文档：[`docs/权限系统设计.md`](../../docs/权限系统设计.md)
//! 落地计划：[`plans/plan23-权限系统.md`](../../plans/plan23-权限系统.md)
//!
//! # 分层
//!
//! ```text
//! ┌─ L3  策略插件   SecurityPolicyPlugin（ABAC/ReBAC/JIT/Macaroon）   ← P4
//! ├─ L2  对象级授权  RLS 行过滤 + 列权限 + 作用域                      ← P2
//! ├─ L1  RBAC 主干   角色×{操作,对象} 矩阵 + 角色层次                  ← P1（rbac）
//! └─ L0  身份认证    Principal + SM9/SM2/API-Key，已验证，绑入 via     ← P0（principal + sm9_auth）
//! ```
//!
//! # 认证主角：SM9（IBC）
//!
//! 公钥即身份字符串，服务端只需 KGC 主公钥即可验签任何身份——免证书、免 PKI、
//! 免公钥注册表。天然契合分布式 / AI Agent / 多租户，且满足信创合规（GB/T 38635）。
//!
//! # 当前状态
//!
//! - **P0 骨架（本提交）**：Principal/Credential 模型 + SM9 IBC 认证器（真实可用）+
//!   RBAC 类型/内置角色定义。SM9 认证器带完整单元测试。
//! - **集成点**（S23.0 已部分打开，非破坏默认关闭）：
//!   - [`crate::executor::dispatch_guard`] 的自签自验已移除（用错位置的 SM9），
//!     `authorize()` 单点已挂入执行链；真正的客户端 SM9 验签由 HTTP/gRPC 边界调用
//!     [`crate::Sm9Authenticator::verify_request`]
//!   - [`crate::mcp::http_security`] 的 `check_auth:82` → 待增 SM9 签名认证分支（S23.0 收尾）
//!   - [`crate::executor::dispatch`] `:56` → `authorize` 已挂（fail-closed：无注入 Authorizer 时仅允许只读操作）

pub mod column_security;
pub mod identity_group;
#[cfg(feature = "auth-oauth")]
pub mod jwt_oauth;
pub mod owner_stamp;
pub mod principal;
pub mod principal_context;
pub mod rbac;
pub mod rls;
pub mod rls_policy;
pub mod session;
/// 用户目录（plan31 2.1）：多用户凭证 + 身份↔角色绑定的系统表事实源与内存缓存。
pub mod user_registry;
#[cfg(feature = "crypto-gm")]
pub mod sm9_auth;
#[cfg(feature = "crypto-gm")]
pub mod sm9_node;

/// 列级安全（Column-Level Security）：按角色控制可见列。
pub use column_security::{ColumnSecurity, ColumnSecurityPolicy, ConditionalMask, MaskAction};
/// 身份组（P1a）：一个用户身份的多 agent 共享行可见性（读侧组判定）。
pub use identity_group::{
    SYS_IDENTITY_LINKS, IdentityGroupRegistry, current_owners, ensure_identity_links_table,
    global_registry, identity_links_entity_def, link_identity, unlink_identity,
};
/// 数据归属章（ownership stamp）：`_pks_owner` 系统列 + 默认行级安全三档模式。
pub use owner_stamp::{
    DENY_OR_MISSING, OWNER_FIELD, OwnerDecisionTrace, OwnerReadDecision, RlsMode,
    apply_owner_read_filter, apply_owner_read_filter_traced, has_owner_field, is_internal_table,
    owner_field_def, owner_read_decision, owner_value, rls_mode, set_rls_mode, stamp_insert_row,
    stamp_insert_rows, strip_owner_from_update, strip_owner_references,
};
pub use principal::{Credential, CredentialKind, Principal, PrincipalKind};
pub use principal_context::{
    AuthSnapshot, current as current_principal, current_auth, scope as scope_principal,
    scope_with_auth,
};
pub use rbac::{
    AuthorizationContext, Authorizer, AuthzDecision, DenyAllAuthorizer, Permission, Privilege,
    RbacAuthorizer, Resource, Role, RoleRegistry,
};
/// 行级安全（RLS）：多租户行过滤 + 越权拒绝。
pub use rls::{RlsConfig, apply_rls_filters, is_rls_active};
/// SQL 声明的 RLS 策略（CREATE/DROP POLICY）：注册表 + 编译后谓词树。
pub use rls_policy::{
    PolicyCmpOp, PolicyExpr, PolicyValue, SqlPolicyDef, SqlPolicyRegistry,
};
pub use session::{DEFAULT_SESSION_TTL_SECS, Session, SessionStore, SessionView};
pub use user_registry::{
    SYS_CREDENTIALS, SYS_ROLES, SYS_USERS, UserEntry, UserRegistry,
    bump_epoch as bump_user_registry_epoch, credential_hash, ensure_user_tables,
    global as global_user_registry, write_user_row,
};
#[cfg(feature = "crypto-gm")]
pub use sm9_auth::{ReplayWindow, Sm9Authenticator, canonical_request, sm3_hash};
#[cfg(feature = "crypto-gm")]
pub use sm9_node::{NodeIdentity, SignedNodeMessage};
/// Plan 24 P0b：JWT/OAuth 外部身份（Bearer 验签 + `__pks_identity_map`）。
#[cfg(feature = "auth-oauth")]
pub use jwt_oauth::{
    IdentityMapEntry, IdentityMapRegistry, JwksKey, JwtAuthError, SYS_IDENTITY_MAP,
    authenticate_bearer, ensure_identity_map_table, global_map_registry,
    identity_map_entity_def, jwks_key_count, revoke_identity, set_expected_audience,
    set_jwks_keys, upsert_identity_mapping,
};
