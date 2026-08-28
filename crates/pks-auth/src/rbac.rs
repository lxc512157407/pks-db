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

use super::Principal;

// ── 内置角色名常量 ────────────────────────────────────────────────────
//
// BUILTIN_SUPER_ADMIN/BUILTIN_PUBLIC 已随 Principal 下沉 pks_common::principal
// （Principal 构造器引用）；此处 re-export 保持 `crate::rbac::BUILTIN_*`
// 引用零改动。其余角色名常量与权限模型留 auth 域。

/// 超管（短路授权，等价现有全局 API Key 持有者）
pub use pks_common::principal::BUILTIN_SUPER_ADMIN;
/// 公共（最小权限，匿名主体默认）
pub use pks_common::principal::BUILTIN_PUBLIC;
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
/// e4fdecfd 引入 deny-before-allow 求值时未同步本 helper——内置角色（READ_ONLY/
/// READ_WRITE/DBA…）的 allow 权限曾被整体误判为 deny，字面语义完全反转
/// （READ_ONLY 连 Select 都被拒）。此修复只改数据不改求值框架。
fn perm(p: Privilege, r: Resource) -> Permission {
    Permission {
        privilege: p,
        resource: r,
        grantable: true,
    }
}

// ── 授权决策 ─────────────────────────────────────────────────────────

/// 授权决策结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthzDecision {
    Allow,
    Deny,
    /// 未决（内置层未命中）→ 交 L3 策略插件链（P4）
    Abstain,
}

impl AuthzDecision {
    pub fn is_allow(self) -> bool {
        matches!(self, AuthzDecision::Allow)
    }
}

/// 授权上下文：一次 DSQP 请求解析出的 (操作, 目标资源)
///
/// # 行级扩展（P1 · 零成本回退）
///
/// - `row_keys` / `row_owner_values`：批量场景传入本批涉及的所有行主键 + (可选) 业务 owner 列值。
/// - 未启用 RLS 的实现可忽略这两个字段；启用 RLS 的实现按行做 ABAC 求值。
/// - 单条 DML 入口填一个元素的切片，与原表级语义 100% 兼容。
#[derive(Debug, Clone)]
pub struct AuthorizationContext {
    /// 请求 DSQP 操作
    pub operation: DsqpOperation,
    /// 目标表（namespace 级授权待 P1 扩展）
    pub table: String,
    /// 本批涉及的行主键（单条 = 1 元素；批量 = N 元素；不查 = 空）
    pub row_keys: Vec<i64>,
    /// 行 owner 列的值（与 row_keys 一一对应；表无 owner 列 = 空 Vec）
    /// 典型用法：tenant_id / user_id 列；RLS 策略 `principal.id == row_owner`。
    pub row_owner_values: Vec<serde_json::Value>,
}

impl Default for AuthorizationContext {
    fn default() -> Self {
        // Default operation 选 `Insert`（最常见写操作）；调用方必须显式覆盖 `operation`。
        // 不可用 `DsqpOperation::default()` —— 该 enum 未 derive Default（避免无意义默认值污染）。
        Self {
            operation: DsqpOperation::Insert,
            table: String::new(),
            row_keys: Vec::new(),
            row_owner_values: Vec::new(),
        }
    }
}

/// 授权器 trait —— L1 RBAC 求值入口
///
/// 实现者：
/// - `DenyAllAuthorizer`（本文件）：fail-closed 占位，P1 前的默认
/// - `RbacAuthorizer`（P1）：真正的角色权限矩阵求值
/// - 插件链（P4）：聚合多 `Authorizer` 决策
pub trait Authorizer: Send + Sync {
    /// 检查 principal 是否可对 ctx 执行操作
    fn authorize(
        &self,
        principal: &Principal,
        ctx: &AuthorizationContext,
    ) -> PksResult<AuthzDecision>;
}

/// fail-closed 占位授权器
///
/// **非超管一律拒绝**。在 P1 真正的 `RbacAuthorizer` 接入前作为安全默认，
/// 确保任何接入授权器的路径不会因"未实现"而放行。
pub struct DenyAllAuthorizer;

impl Authorizer for DenyAllAuthorizer {
    fn authorize(
        &self,
        principal: &Principal,
        _ctx: &AuthorizationContext,
    ) -> PksResult<AuthzDecision> {
        // 🟠-auth-3: 禁用主体即时拒绝
        if !principal.enabled {
            return Ok(AuthzDecision::Deny);
        }
        if principal.is_super_admin() {
            return Ok(AuthzDecision::Allow);
        }
        Err(PksError::PermissionDenied(
            "RBAC 未启用：仅超管放行（fail-closed 占位）".into(),
        ))
    }
}

/// RBAC 授权器（P1）：基于角色/权限矩阵的求值器。
///
/// 决策顺序：
/// 1. deny_ops 显式拒绝（优先级最高）
/// 2. allow_ops 显式允许
/// 3. 命中 resource_patterns 允许
/// 4. 否则 Abstain（交 L3 插件链，P4）
///
/// 注：P1 暂不实现 namespace/行级过滤，那属于 P2。
pub struct RbacAuthorizer {
    registry: Arc<RoleRegistry>,
}

impl RbacAuthorizer {
    pub fn new(registry: Arc<RoleRegistry>) -> Self {
        Self { registry }
    }

    /// 逐角色逐权限检查权限矩阵，返回授权决策（deny 优先于 allow）。
    /// 未命中任何规则返回 None，由调用方执行 fail-closed Deny。
    fn evaluate_permissions(
        &self,
        principal: &Principal,
        ctx: &AuthorizationContext,
        needed: Privilege,
    ) -> Option<AuthzDecision> {
        // 1. deny 优先（显式拒绝最高优先级）——检查所有角色的所有权限，
        //    命中 (privilege匹配 + resource覆盖目标表 + 非 grantable) 即 Deny
        for role_name in &principal.roles {
            if let Some(role) = self.registry.get(role_name) {
                for p in &role.permissions {
                    if p.privilege == needed && p.resource.covers_table(&ctx.table) && !p.grantable
                    {
                        // deny: grantable=false 的权限表示"被拒绝此操作"
                        // （约定：permission.grantable=false = deny 规则；true = allow 且可转授）
                        tracing::warn!(
                            principal_id = %principal.id,
                            op = %ctx.operation,
                            table = %ctx.table,
                            role = %role.name,
                            "S23.1: RBAC 显式拒绝（deny_ops）"
                        );
                        return Some(AuthzDecision::Deny);
                    }
                }
            }
        }

        // 2. allow ——命中 (privilege匹配 + resource覆盖目标表 + grantable) 即 Allow
        for role_name in &principal.roles {
            if let Some(role) = self.registry.get(role_name) {
                for p in &role.permissions {
                    if p.privilege == needed && p.resource.covers_table(&ctx.table) && p.grantable {
                        return Some(AuthzDecision::Allow);
                    }
                }
            }
        }

        None
    }
}

impl Authorizer for RbacAuthorizer {
    fn authorize(
        &self,
        principal: &Principal,
        ctx: &AuthorizationContext,
    ) -> PksResult<AuthzDecision> {
        // 🟠-auth-3: 禁用主体即时拒绝（不论角色权限，enabled=false 一律 Deny）
        if !principal.enabled {
            return Ok(AuthzDecision::Deny);
        }

        // Super admin 直接放行
        if principal.is_super_admin() {
            return Ok(AuthzDecision::Allow);
        }

        let needed = match Privilege::from_operation(&ctx.operation) {
            Some(p) => p,
            None => {
                // 操作不在 RBAC 映射内（如事务控制/监控），默认拒绝（fail-closed）
                tracing::warn!(
                    principal_id = %principal.id,
                    op = %ctx.operation,
                    table = %ctx.table,
                    "S23.1: RBAC 无法映射操作，拒绝"
                );
                return Ok(AuthzDecision::Deny);
            }
        };

        // 🔴-auth-1 修复：逐角色逐权限检查，带 resource table 过滤。
        // 1. deny 优先（显式拒绝最高优先级）——命中 (privilege匹配 + 覆盖表 + 非 grantable) 即 Deny
        // 2. allow ——命中 (privilege匹配 + 覆盖表 + grantable) 即 Allow
        // 3. 未命中 → Deny（fail-closed）
        if let Some(decision) = self.evaluate_permissions(principal, ctx, needed) {
            return Ok(decision);
        }

        // 3. 未命中任何允许 → Deny
        tracing::warn!(
            principal_id = %principal.id,
            op = %ctx.operation,
            table = %ctx.table,
            "S23.1: RBAC 授权拒绝（权限不足或表不匹配）"
        );
        Ok(AuthzDecision::Deny)
    }
}

#[derive(Debug)]
pub struct RoleRegistry {
    roles: RwLock<HashMap<String, Role>>,
}

impl Default for RoleRegistry {
    fn default() -> Self {
        let registry = Self {
            roles: RwLock::new(HashMap::new()),
        };
        for role in Role::builtin_roles() {
            registry.register(role);
        }
        registry
    }
}

impl RoleRegistry {
    /// 注册 / 覆盖角色
    pub fn register(&self, role: Role) {
        if let Ok(mut roles) = self.roles.write() {
            roles.insert(role.name.clone(), role);
        }
    }

    /// 查询角色定义
    pub fn get(&self, name: &str) -> Option<Role> {
        self.roles.read().ok().and_then(|r| r.get(name).cloned())
    }

    /// 已注册角色数
    pub fn len(&self) -> usize {
        self.roles.read().map(|r| r.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 已注册角色名快照（排序稳定输出；管理面列表用——plan31 2.1）。
    pub fn role_names(&self) -> Vec<String> {
        self.roles
            .read()
            .map(|r| {
                let mut names: Vec<String> = r.keys().cloned().collect();
                names.sort();
                names
            })
            .unwrap_or_default()
    }

    // ── P3-4：ACL 变更方法（供 WAL apply 调用） ─────────────────────────

    /// 创建角色（幂等：已存在则跳过）
    pub fn create_role(&self, role: Role) -> PksResult<()> {
        if role.is_builtin {
            return Err(PksError::PermissionDenied(
                "不能通过 WAL 创建内置角色".into(),
            ));
        }
        if let Ok(mut roles) = self.roles.write() {
            if roles.contains_key(&role.name) {
                tracing::debug!(role = %role.name, "CreateRole 幂等跳过");
                return Ok(());
            }
            roles.insert(role.name.clone(), role);
        }
        Ok(())
    }

    /// 删除角色（保护内置角色；幂等：不存在则跳过）
    pub fn drop_role(&self, name: &str) -> PksResult<()> {
        if Role::builtin_roles().iter().any(|r| r.name == name) {
            return Err(PksError::PermissionDenied(format!(
                "不能删除内置角色: {}",
                name
            )));
        }
        if let Ok(mut roles) = self.roles.write()
            && roles.remove(name).is_none()
        {
            tracing::debug!(role = %name, "DropRole 幂等跳过");
        }
        Ok(())
    }

    /// 给角色授予权限（幂等：已存在则跳过）
    pub fn grant_permission(
        &self,
        role_name: &str,
        privilege: Privilege,
        resource: Resource,
    ) -> PksResult<()> {
        if let Ok(mut roles) = self.roles.write() {
            if let Some(role) = roles.get_mut(role_name) {
                if role
                    .permissions
                    .iter()
                    .any(|p| p.privilege == privilege && p.resource == resource)
                {
                    tracing::debug!(role = %role_name, "GrantPermission 幂等跳过");
                    return Ok(());
                }
                role.permissions.push(Permission {
                    privilege,
                    resource,
                    // 🟠-18.101 修复：grantable=false 在本系统中表示 Deny 规则
                    // （见 authorizer L378-380），grant_permission 应创建 Allow 规则。
                    // 原硬编码 grantable: false = 管理员授予权限实际产生拒绝记录。
                    grantable: true,
                });
            } else {
                return Err(PksError::Internal(format!("role not found: {}", role_name)));
            }
        }
        Ok(())
    }

    /// 撤销角色权限（幂等：不存在则跳过）
    pub fn revoke_permission(
        &self,
        role_name: &str,
        privilege: Privilege,
        resource: &Resource,
    ) -> PksResult<()> {
        if let Ok(mut roles) = self.roles.write() {
            if let Some(role) = roles.get_mut(role_name) {
                let before = role.permissions.len();
                role.permissions
                    .retain(|p| !(p.privilege == privilege && &p.resource == resource));
                if role.permissions.len() == before {
                    tracing::debug!(role = %role_name, "RevokePermission 幂等跳过");
                }
            } else {
                return Err(PksError::Internal(format!("role not found: {}", role_name)));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_roles_registered() {
        let reg = RoleRegistry::default();
        assert!(reg.get(BUILTIN_SUPER_ADMIN).is_some());
        assert!(reg.get(BUILTIN_PUBLIC).is_some());
        assert!(reg.get(BUILTIN_AGENT_SCOPED).is_some());
        assert_eq!(reg.len(), 7);
    }

    #[test]
    fn privilege_from_operation_mapping() {
        assert_eq!(
            Privilege::from_operation(&DsqpOperation::Select),
            Some(Privilege::Select)
        );
        assert_eq!(
            Privilege::from_operation(&DsqpOperation::Insert),
            Some(Privilege::Insert)
        );
        assert_eq!(
            Privilege::from_operation(&DsqpOperation::Call),
            Some(Privilege::Execute)
        );
    }

    #[test]
    fn resource_pattern_matching() {
        // 后缀通配 "memory_*" → 匹配 "memory_" 开头的任意表
        assert!(Resource::TablePattern("memory_*".into()).covers_table("memory_events"));
        assert!(Resource::TablePattern("memory_*".into()).covers_table("memory_xyz"));
        assert!(!Resource::TablePattern("memory_*".into()).covers_table("memory")); // 无下划线分隔
        assert!(!Resource::TablePattern("memory_*".into()).covers_table("messages"));
        // 前缀通配 "*_events" → 匹配 "_events" 结尾的任意表
        assert!(Resource::TablePattern("*_events".into()).covers_table("memory_events"));
        assert!(Resource::TablePattern("*_events".into()).covers_table("audit_events"));
        // 精确 / 特殊
        assert!(Resource::Cluster.covers_table("anything"));
        assert!(Resource::Table("users".into()).covers_table("users"));
        assert!(!Resource::Table("users".into()).covers_table("orders"));
    }

    #[test]
    fn deny_all_allows_super_admin_only() {
        let authz = DenyAllAuthorizer;
        let ctx = AuthorizationContext {
            operation: DsqpOperation::Select,
            table: "messages".into(),
            ..Default::default()
        };
        // 超管放行
        assert_eq!(
            authz
                .authorize(&Principal::super_admin("root"), &ctx)
                .unwrap(),
            AuthzDecision::Allow
        );
        // 非超管 fail-closed
        let err = authz.authorize(&Principal::anonymous(), &ctx).unwrap_err();
        assert!(matches!(err, PksError::PermissionDenied(_)));
    }
}
