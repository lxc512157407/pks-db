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
                pks_common::i18n::msg("builtin roles cannot be created via WAL", &[]),
            ));
        }
        if let Ok(mut roles) = self.roles.write() {
            if roles.contains_key(&role.name) {
                tracing::debug!(role = %role.name, "CreateRole idempotent skip");
                return Ok(());
            }
            roles.insert(role.name.clone(), role);
        }
        Ok(())
    }

    /// 删除角色（保护内置角色；幂等：不存在则跳过）
    pub fn drop_role(&self, name: &str) -> PksResult<()> {
        if Role::builtin_roles().iter().any(|r| r.name == name) {
            return Err(PksError::PermissionDenied(
                pks_common::i18n::msg("builtin role cannot be dropped: {0}", &[name]),
            ));
        }
        if let Ok(mut roles) = self.roles.write()
            && roles.remove(name).is_none()
        {
            tracing::debug!(role = %name, "DropRole idempotent skip");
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
                    tracing::debug!(role = %role_name, "GrantPermission idempotent skip");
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
                    tracing::debug!(role = %role_name, "RevokePermission idempotent skip");
                }
            } else {
                return Err(PksError::Internal(format!("role not found: {}", role_name)));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod registry_tests {
    use super::*;
    use crate::rbac::model::{Privilege, Resource};

    fn custom_role(name: &str) -> Role {
        Role {
            name: name.into(),
            permissions: vec![],
            is_builtin: false,
        }
    }

    // === 默认装载 ===

    #[test]
    fn default_loads_builtin_roles() {
        let reg = RoleRegistry::default();
        assert!(!reg.is_empty());
        assert!(reg.len() >= Role::builtin_roles().len(), "内置角色全量装载");
        let names = reg.role_names();
        assert_eq!(names, {
            let mut n = names.clone();
            n.sort();
            n
        }, "role_names 输出应排序稳定");
    }

    // === register/get/覆盖 ===

    #[test]
    fn register_get_and_override() {
        let reg = RoleRegistry::default();
        let before = reg.len();
        reg.register(custom_role("auditor"));
        assert_eq!(reg.len(), before + 1);
        assert!(reg.get("auditor").is_some());
        assert_eq!(reg.get("auditor").unwrap().permissions.len(), 0);

        // register 覆盖同名
        let mut r2 = custom_role("auditor");
        r2.permissions.push(Permission {
            privilege: Privilege::Select,
            resource: Resource::Table("t".into()),
            grantable: true,
        });
        reg.register(r2);
        assert_eq!(reg.len(), before + 1, "覆盖不增条目");
        assert_eq!(reg.get("auditor").unwrap().permissions.len(), 1);
    }

    // === create_role 内置保护 + 幂等 ===

    #[test]
    fn create_role_rejects_builtin() {
        let reg = RoleRegistry::default();
        let builtin = Role::builtin_roles().remove(0);
        let r = reg.create_role(builtin);
        assert!(
            matches!(r, Err(PksError::PermissionDenied(_))),
            "{}",
            pks_common::i18n::msg("builtin roles must not be created via WAL", &[])
        );
    }

    #[test]
    fn create_role_idempotent() {
        let reg = RoleRegistry::default();
        reg.create_role(custom_role("r1")).unwrap();
        reg.create_role(custom_role("r1")).unwrap(); // 幂等跳过
        assert!(reg.get("r1").is_some());
        let names = reg.role_names();
        assert_eq!(names.iter().filter(|n| *n == "r1").count(), 1);
    }

    // === drop_role 保护与幂等 ===

    #[test]
    fn drop_role_builtin_protected_and_custom_ok() {
        let reg = RoleRegistry::default();
        let builtin_name = Role::builtin_roles()[0].name.clone();
        assert!(matches!(
            reg.drop_role(&builtin_name),
            Err(PksError::PermissionDenied(_))
        ));

        reg.register(custom_role("temp"));
        reg.drop_role("temp").unwrap();
        assert!(reg.get("temp").is_none());
        reg.drop_role("temp").unwrap(); // 幂等
        reg.drop_role("never-existed").unwrap(); // 不存在跳过不报错
    }

    // === grant/revoke 生命周期 ===

    #[test]
    fn grant_creates_allow_rule_and_is_idempotent() {
        let reg = RoleRegistry::default();
        reg.register(custom_role("writer"));
        reg.grant_permission("writer", Privilege::Insert, Resource::Table("orders".into()))
            .unwrap();
        let role = reg.get("writer").unwrap();
        assert_eq!(role.permissions.len(), 1);
        // 🟠-18.101 回归：授权必须产生 Allow（grantable=true）
        assert!(role.permissions[0].grantable, "授权产生 Allow 规则");

        // 幂等：重复 grant 不翻倍
        reg.grant_permission("writer", Privilege::Insert, Resource::Table("orders".into()))
            .unwrap();
        assert_eq!(reg.get("writer").unwrap().permissions.len(), 1, "重复授权跳过");
    }

    #[test]
    fn grant_on_missing_role_errors() {
        let reg = RoleRegistry::default();
        let r = reg.grant_permission("ghost", Privilege::Select, Resource::Cluster);
        assert!(matches!(r, Err(PksError::Internal(_))));
    }

    #[test]
    fn revoke_removes_exact_match_only() {
        let reg = RoleRegistry::default();
        reg.register(custom_role("multi"));
        reg.grant_permission("multi", Privilege::Select, Resource::Table("t1".into()))
            .unwrap();
        reg.grant_permission("multi", Privilege::Select, Resource::Table("t2".into()))
            .unwrap();
        reg.grant_permission("multi", Privilege::Insert, Resource::Table("t1".into()))
            .unwrap();

        // 只撤 (Select, t1)
        reg.revoke_permission("multi", Privilege::Select, &Resource::Table("t1".into()))
            .unwrap();
        let role = reg.get("multi").unwrap();
        assert_eq!(role.permissions.len(), 2, "精确匹配撤销");
        assert!(!role.permissions.iter().any(|p|
            p.privilege == Privilege::Select && p.resource == Resource::Table("t1".into())));

        // 幂等：撤不存在的组合 no-op
        reg.revoke_permission("multi", Privilege::Drop, &Resource::Cluster).unwrap();
        assert_eq!(reg.get("multi").unwrap().permissions.len(), 2);

        // 未知角色报错
        assert!(matches!(
            reg.revoke_permission("ghost", Privilege::Select, &Resource::Cluster),
            Err(PksError::Internal(_))
        ));
    }
}
