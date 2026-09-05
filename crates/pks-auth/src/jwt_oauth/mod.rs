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
//!
//! 第二十四拆（jwt_oauth.rs 623 行 → 5 文件目录）：
//! - `jwks`：验签密钥配置（set_jwks_keys/select_key）
//! - `auth`：TrustedClaims/AudClaim + authenticate_bearer + JwtAuthError
//! - `identity_map`：IdentityMapEntry/Registry + __pks_identity_map 系统表

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use serde::{Deserialize, Serialize};

/// 外部身份映射系统表名（双下划线前缀 = 内部表）。
pub const SYS_IDENTITY_MAP: &str = "__pks_identity_map";

pub use auth::{JwtAuthError, TrustedClaims, authenticate_bearer, set_expected_audience};
pub use identity_map::{
    IdentityMapEntry, IdentityMapRegistry, ensure_identity_map_table, global_map_registry,
    identity_map_entity_def, revoke_identity, upsert_identity_mapping,
};
pub use jwks::{JwksKey, jwks_key_count, set_jwks_keys};

mod auth;
mod identity_map;
mod jwks;
#[cfg(test)]
mod tests;
