//! RBAC 角色注册表——RoleRegistry（内置角色装载 + GRANT/REVOKE 运行时维护）。

use std::collections::HashMap;
use std::sync::RwLock;

use pks_common::error::{PksError, PksResult};

use super::model::{Permission, Privilege, Resource, Role};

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
