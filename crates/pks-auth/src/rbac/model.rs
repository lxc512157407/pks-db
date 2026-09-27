//! L1 RBAC 主干 —— 角色 × {权限, 对象} 矩阵（P1 实现，本文件为骨架）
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

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use pks_common::error::{PksError, PksResult};
use pks_common::protocol_types::DsqpOperation;

use crate::Principal;

// ── 内置角色名常量 ────────────────────────────────────────────────────
//
// BUILTIN_SUPER_ADMIN/BUILTIN_PUBLIC 已随 Principal 下沉 pks_common::principal
// （Principal 构造器引用）；此处 re-export 保持 `crate::rbac::BUILTIN_*`
// 引用零改动。其余角色名常量与权限模型留 auth 域。

/// 公共（最小权限，匿名主体默认）
pub use pks_common::principal::BUILTIN_PUBLIC;
/// 超管（短路授权，等价现有全局 API Key 持有者）
pub use pks_common::principal::BUILTIN_SUPER_ADMIN;
/// DBA（建表/改结构/管理索引，无用户管理）
pub const BUILTIN_DBA: &str = "dba";
/// 读写（CRUD，无 DDL/无管理）
pub const BUILTIN_READ_WRITE: &str = "read_write";
/// 只读（query/get/search 系列）
pub const BUILTIN_READ_ONLY: &str = "read_only";
/// Agent 作用域（= 现有沙箱：绑定具体表/操作 + QPS）
pub const BUILTIN_AGENT_SCOPED: &str = "agent_scoped";
/// 向量检索专用（折叠 [`pks_common::storage_backend::vector::rbac`]）
pub const BUILTIN_VECTOR_SEARCH: &str = "vector_search";

// ── 权限模型 ─────────────────────────────────────────────────────────

/// 系统权限 / 对象权限（Oracle 二分法）
///
/// 映射到 DSQP 9 个标准操作 + DDL + 管理类。详见设计文档 §6.2。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Privilege {
    // —— 系统权限 ——
    CreateTable,
    Drop,
    Alter,
    Truncate,
    CreateNamespace,
    ManageUsers,
    ManageRoles,
    ClusterAdmin,
    Backup,
    Export,
    // —— 会话控制 ——
    TransactionControl,
    // —— 对象权限 ——
    Select,
    Insert,
    Update,
    Delete,
    References,
    Usage,
    Execute,
}

impl Privilege {
    /// 将 DSQP 操作映射到所需的对象权限（授权检查的入口）
    ///
    /// 返回 `None` 表示该操作无需对象权限——事务控制（Begin/Commit/Rollback）、
    /// 监控（Metrics）、索引维护/构建、配置类等，由系统权限或内部逻辑判定，
    /// P1 真正求值器接入时细化。
    ///
    /// 注意：建表/改表/清空在 PKS-DB 里走 `PksDb::create_table()` 等**引擎 API 方法**，
    /// 不是 DSQP 操作，因此此处不映射——对应 `CreateTable`/`Alter`/`Truncate` 等
    /// 系统权限在 API 方法层检查（P1）。
    pub fn from_operation(op: &DsqpOperation) -> Option<Privilege> {
        use DsqpOperation::*;
        match op {
            // 读 / 检索类 → SELECT（含向量/文本/混合/空间/DiskANN/图/列存/KG 读）
            Select | Aggregate | ColumnarScan | ColumnarAggregate | ColumnarFilter
            | VectorSearch | TextSearch | HybridSearch | SpatialSearch | SpatialKnn
            | DiskAnnSearch | VectorRangeSearch | BatchVectorSearch | GraphRagSearch
            | GraphRagBatchSearch | GraphRagCommunities | GraphMatch | GraphKhop
            | GraphShortestPath | GraphQueryEdge | GraphQueryDegree | GraphTopNodes
            | AltIndexLookup | AltIndexStats | KgQuery | KgPathQuery | KgTransitiveClosure
            | KgForwardReason | KgStats | VectorStats | QueryView => Some(Privilege::Select),

            // 写入类 → INSERT
            Insert | BulkInsert | Upsert | BulkUpsert | ColumnarInsert | GraphRagInsert
            | KgAddTriple | GraphAddEdge => Some(Privilege::Insert),

            // 更新 / 修改类 → UPDATE
            Update | AutoEmbed => Some(Privilege::Update),

            // 删除类 → DELETE
            Delete | Forget => Some(Privilege::Delete),

            // DDL 删除 → DROP（对象级）
            DropTable | DropView => Some(Privilege::Drop),

            // 执行 / Agent 类 → EXECUTE
            Call | Actuate | Remember | Recall | Saga | Pipeline | CamalTune => {
                Some(Privilege::Execute)
            }

            // 备份 / 恢复 → BACKUP
            Backup | Restore => Some(Privilege::Backup),

            // 其余（事务控制、监控、索引构建/维护、配置、Dedup/Vector 维护、
            // CreateView、Observe/Subscribe 等）暂返回 None，P1 细化。
            // 注：Begin/Commit/Rollback 映射到 TransactionControl（会话控制，非数据访问）。
            Begin | Commit | Rollback => Some(Privilege::TransactionControl),
            _ => None,
        }
    }
}

/// 授权对象层级：cluster > tenant > namespace > table > column > row
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Resource {
    /// 全集群（系统权限挂这里）
    Cluster,
    /// 租户作用域
    Tenant(String),
    /// namespace（≈ schema，存储分区，非安全边界）
    Namespace(String),
    /// 具体表
    Table(String),
    /// 表通配（如 `"memory_*"`，授权时展开）
    TablePattern(String),
    /// 具体列 (table, column)
    Column(String, String),
}

impl Resource {
    /// 判断给定表名是否被本资源覆盖（通配匹配）
    pub fn covers_table(&self, table: &str) -> bool {
        match self {
            Resource::Cluster => true,
            Resource::Table(t) => t == table,
            Resource::TablePattern(pat) => matches_pattern(pat, table),
            _ => false,
        }
    }
}

/// shell-glob 风格通配（仅支持 `*` 前缀/后缀，足够 RBAC 场景）
fn matches_pattern(pattern: &str, name: &str) -> bool {
    if let Some(suffix) = pattern.strip_prefix('*') {
        name.ends_with(suffix)
    } else if let Some(prefix) = pattern.strip_suffix('*') {
        name.starts_with(prefix)
    } else {
        pattern == name
    }
}

/// 一条权限授权
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Permission {
    pub privilege: Privilege,
    pub resource: Resource,
    /// 是否可转授（`WITH GRANT OPTION`，仿 Oracle/PG）
    pub grantable: bool,
}

/// 角色 —— 权限集合 + 可选行过滤/列策略/QPS
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Role {
    pub name: String,
    pub permissions: Vec<Permission>,
    pub is_builtin: bool,
}

impl Role {
    /// 构造内置角色定义表（P1 求值器与目录表初始化共用）
    ///
    /// 详见设计文档 §6.3 角色层次。
    pub fn builtin_roles() -> Vec<Role> {
        use Privilege::*;
        vec![
            Role {
                name: BUILTIN_SUPER_ADMIN.into(),
                permissions: vec![Permission {
                    privilege: ClusterAdmin,
                    resource: Resource::Cluster,
                    grantable: true,
                }],
                is_builtin: true,
            },
            Role {
                name: BUILTIN_DBA.into(),
                permissions: vec![
                    perm(CreateTable, Resource::Cluster),
                    perm(Drop, Resource::Cluster),
                    perm(Alter, Resource::Cluster),
                    perm(Truncate, Resource::Cluster),
                    perm(CreateNamespace, Resource::Cluster),
                ],
                is_builtin: true,
            },
            Role {
                name: BUILTIN_READ_WRITE.into(),
                permissions: vec![
                    perm(Select, Resource::Cluster),
                    perm(Insert, Resource::Cluster),
                    perm(Update, Resource::Cluster),
                    perm(Delete, Resource::Cluster),
                    // §11.25 权限域确认修复：Begin/Commit/Rollback 映射到
                    // TransactionControl，此前不在任何内置角色域——read_write
                    // 有 DML 权限却无法使用显式事务（真功能缺陷，既有测试全
                    // 走 super_admin 旁路从未暴露）。能写即能包事务；只读
                    // 角色维持无事务（fail-closed 不变）。
                    perm(TransactionControl, Resource::Cluster),
                ],
                is_builtin: true,
            },
            Role {
                name: BUILTIN_READ_ONLY.into(),
                permissions: vec![perm(Select, Resource::Cluster)],
                is_builtin: true,
            },
            Role {
                name: BUILTIN_PUBLIC.into(),
                // public 是所有用户的默认角色（含 anonymous）。
                // 安全原则：fail-closed。匿名主体仅获得只读（Select）权限，不含任何 DML。
                // 嵌入式场景如需 DML，应通过 principal scope 注入 super_admin 或
                // 自定义 RoleRegistry 显式授予（ffi.rs 模式）。
                // 原设计（全 CRUD）等于默认部署无认证全集群数据破坏——这不是"便利"而是安全漏洞。
                // grantable=true 表示 allow（evaluate_permissions 约定：!grantable = deny 规则）。
                permissions: vec![Permission {
                    privilege: Privilege::Select,
                    resource: Resource::Cluster,
                    grantable: true,
                }],
                is_builtin: true,
            },
            // agent_scoped / vector_search 的 permissions 来自运行时沙箱/向量 RBAC，
            // 此处仅声明角色存在，具体权限在 P1 折叠时注入。
            Role {
                name: BUILTIN_AGENT_SCOPED.into(),
                permissions: vec![],
                is_builtin: true,
            },
            Role {
                name: BUILTIN_VECTOR_SEARCH.into(),
                permissions: vec![perm(Select, Resource::Cluster)],
                is_builtin: true,
            },
        ]
    }
}

/// 内置角色的 allow 权限构造器。
///
/// `grantable: true` = allow 规则（evaluate_permissions 约定：`!grantable` 是 deny）。
/// e4fdecfd〔sha 验伪 2026-09-18〕 引入 deny-before-allow 求值时未同步本 helper——内置角色（READ_ONLY/
/// READ_WRITE/DBA…）的 allow 权限曾被整体误判为 deny，字面语义完全反转
/// （READ_ONLY 连 Select 都被拒）。此修复只改数据不改求值框架。
fn perm(p: Privilege, r: Resource) -> Permission {
    Permission {
        privilege: p,
        resource: r,
        grantable: true,
    }
}

#[cfg(test)]
mod killer_tests {
    use super::*;

    /// 变异杀手（2026-09-26 第四批）：from_operation 代表性映射 + None 面；
    /// matches_pattern 三形态。
    #[test]
    fn killer_from_operation_mapping() {
        use pks_common::protocol_types::DsqpOperation::*;
        use super::Privilege;
        assert_eq!(Privilege::from_operation(&Select), Some(Privilege::Select));
        assert_eq!(Privilege::from_operation(&Insert), Some(Privilege::Insert));
        assert_eq!(Privilege::from_operation(&Update), Some(Privilege::Update));
        assert_eq!(Privilege::from_operation(&Delete), Some(Privilege::Delete));
        assert_eq!(Privilege::from_operation(&DropTable), Some(Privilege::Drop));
        assert_eq!(Privilege::from_operation(&Backup), Some(Privilege::Backup));
        assert_eq!(Privilege::from_operation(&Begin), Some(Privilege::TransactionControl));
        // None 面（P1 未细化）
        assert_eq!(Privilege::from_operation(&CreateView), None);
    }

    #[test]
    fn killer_matches_pattern() {
        assert!(matches_pattern("orders", "orders"), "精确");
        assert!(matches_pattern("ord*", "orders"), "前缀");
        assert!(matches_pattern("*ers", "orders"), "后缀");
        assert!(!matches_pattern("ord*", "others"));
        assert!(!matches_pattern("*ers", "other"));
        assert!(!matches_pattern("orders", "other"));
        assert!(matches_pattern("*", ""), "裸 * 匹配一切含空串: ends_with 空串恒真");
        assert!(matches_pattern("*", "x"));
    }
}
