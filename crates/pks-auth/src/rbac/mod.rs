//! L1 RBAC 主干 —— 角色 × {权限, 对象} 矩阵（P1 实现）
//!
//! 现有沙箱 [`pks_common::storage_backend::sandbox`] 的 `SandboxPolicy { allowed_operations,
//! allowed_tables, max_qps }` **就是一个角色**；本模块把它泛化为标准 RBAC。
//!
//! # 状态
//!
//! 本文件提供 P1 所需的全部类型定义、内置角色名常量、内置角色定义，
//! 以及 `Authorizer` trait 与 fail-closed 占位实现 `DenyAllAuthorizer`。
//! 真正的权限矩阵求值逻辑（`evaluate`）在 Plan 23 S23.1 填实。
//!
//! # 对标
//!
//! - NIST RBAC（INCITS 359-2004）：角色层次 + 约束 + 职责分离
//! - SQL DCL：GRANT / REVOKE / WITH GRANT OPTION
//! - Oracle 系统权限 / 对象权限二分法
//!
//! 第二十二拆（rbac.rs 680 行 → 4 文件目录）：
//! - `model`：Privilege/Resource/Permission/Role 类型与内置角色
//! - `authorizer`：AuthzDecision/AuthorizationContext/Authorizer trait/DenyAll/Rbac
//! - `registry`：RoleRegistry

pub use authorizer::{AuthorizationContext, AuthzDecision, Authorizer, DenyAllAuthorizer, RbacAuthorizer};
pub use model::{
    BUILTIN_AGENT_SCOPED, BUILTIN_DBA, BUILTIN_PUBLIC, BUILTIN_READ_ONLY, BUILTIN_READ_WRITE,
    BUILTIN_SUPER_ADMIN, BUILTIN_VECTOR_SEARCH, Permission, Privilege, Resource, Role,
};
pub use registry::RoleRegistry;

mod authorizer;
mod model;
mod registry;
#[cfg(test)]
mod tests;
