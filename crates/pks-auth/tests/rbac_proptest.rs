//! RBAC 授权决策 Proptest（pks-auth，安全核心不变式）。
//!
//! 被测：RbacAuthorizer::authorize（rbac.rs:427，trait Authorizer 入口）。
//! 决策语义：禁用主体→Deny；超管→Allow；deny 规则（grantable=false）优先于
//! allow（grantable=true）；无任何命中→Deny（fail-closed）。
//!
//! 属性（随机角色矩阵 × 随机主体 × 随机请求）：
//! 1. 禁用主体恒 Deny（无论权限矩阵多豪华）
//! 2. 超管恒 Allow（无需任何角色）
//! 3. deny 优先：同一主体同时有 allow 与 deny 命中 ⇒ 必 Deny
//    （跨角色也算——任一角色的 deny 压过所有角色的 allow）
// 4. 无角色主体恒 Deny（fail-closed，权限矩阵再大与它无关）
// 5. 决策确定性：同 (principal, ctx) 重复求值一致
// 6. 表覆盖语义：Resource::Table(t) 只覆盖 t 本身；Cluster 覆盖一切
use pks_auth::rbac::{
    AuthorizationContext, Permission, Privilege, Resource, Role, RoleRegistry, RbacAuthorizer,
};
use pks_common::principal::Principal;
use pks_common::protocol_types::operation::DsqpOperation;
use proptest::prelude::*;
use std::sync::Arc;

/// 随机权限：Insert/Select 权限 × 表资源（3 张表）× allow/deny
fn arb_permission() -> impl Strategy<Value = Permission> {
    (
        prop_oneof![Just(Privilege::Insert), Just(Privilege::Select)],
        "[ab]c".prop_map(Resource::Table),
        any::<bool>(),
    )
        .prop_map(|(privilege, resource, grantable)| Permission {
            privilege,
            resource,
            grantable,
        })
}

fn arb_role_name(i: usize) -> String {
    format!("role{i}")
}

/// 主体：随机角色名子集（引用 registry 里注册的 role0..3）
fn arb_principal() -> impl Strategy<Value = Principal> {
    prop::collection::vec(0u8..4, 0..3).prop_map(|role_ids| Principal {
        id: "fuzz-user".into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: role_ids.into_iter().map(|i| arb_role_name(i as usize)).collect(),
        enabled: true,
    })
}

fn registry_with(roles: Vec<Role>) -> Arc<RoleRegistry> {
    let reg = RoleRegistry::default();
    for r in roles {
        reg.register(r);
    }
    Arc::new(reg)
}

fn authorizer(roles: Vec<Role>) -> RbacAuthorizer {
    RbacAuthorizer::new(registry_with(roles))
}

fn ctx(op: DsqpOperation, table: &str) -> AuthorizationContext {
    AuthorizationContext {
        operation: op,
        table: table.into(),
        ..Default::default()
    }
}

use pks_auth::rbac::AuthzDecision;
use pks_auth::rbac::Authorizer;

proptest! {
    /// 属性 1：禁用主体恒 Deny
    #[test]
    fn prop_disabled_principal_always_deny(
        roles in prop::collection::vec(
            (0u8..4, prop::collection::vec(arb_permission(), 0..4)), 0..4),
        principal in arb_principal(),
        table in "[ab]c",
    ) {
        let role_defs: Vec<Role> = roles.into_iter().map(|(i, perms)| Role {
            name: arb_role_name(i as usize),
            permissions: perms,
            is_builtin: false,
        }).collect();
        let authz = authorizer(role_defs);
        let mut p = principal;
        p.enabled = false;
        let d = authz.authorize(&p, &ctx(DsqpOperation::Insert, &table)).unwrap();
        prop_assert!(matches!(d, AuthzDecision::Deny), "禁用主体必须 Deny，得到 {d:?}");
    }

    /// 属性 2：超管恒 Allow（零角色）
    #[test]
    fn prop_super_admin_always_allow(table in "[ab]c") {
        let authz = authorizer(vec![]); // 空矩阵也行
        let sa = Principal::super_admin("root");
        let d = authz.authorize(&sa, &ctx(DsqpOperation::Insert, &table)).unwrap();
        prop_assert!(matches!(d, AuthzDecision::Allow));
    }

    /// 属性 3：deny 优先——构造主体持有 roleA(deny on t) + roleB(allow on t) ⇒ Deny
    #[test]
    fn prop_deny_overrides_allow(table in "[ab]c", priv_kind in 0u8..2) {
        let (op, priv_) = if priv_kind == 0 {
            (DsqpOperation::Insert, Privilege::Insert)
        } else {
            (DsqpOperation::Select, Privilege::Select)
        };
        let deny_role = Role {
            name: "role0".into(),
            permissions: vec![Permission {
                privilege: priv_,
                resource: Resource::Table(table.clone()),
                grantable: false, // deny 规则
            }],
            is_builtin: false,
        };
        let allow_role = Role {
            name: "role1".into(),
            permissions: vec![Permission {
                privilege: priv_,
                resource: Resource::Cluster, // 最宽 allow
                grantable: true,
            }],
            is_builtin: false,
        };
        let authz = authorizer(vec![deny_role, allow_role]);
        let p = Principal {
            id: "u".into(),
            kind: pks_common::principal::PrincipalKind::User,
            tenant_id: None,
            roles: vec!["role0".into(), "role1".into()],
            enabled: true,
        };
        let d = authz.authorize(&p, &ctx(op, &table)).unwrap();
        prop_assert!(matches!(d, AuthzDecision::Deny),
            "deny(Table) 必须压过 allow(Cluster)，得到 {d:?}");
    }

    /// 属性 4：无角色主体恒 Deny（fail-closed）
    #[test]
    fn prop_no_roles_fail_closed(
        roles in prop::collection::vec(
            prop::collection::vec(arb_permission(), 0..4), 0..4),
        table in "[ab]c",
    ) {
        let role_defs: Vec<Role> = roles.into_iter().enumerate().map(|(i, perms)| Role {
            name: arb_role_name(i),
            permissions: perms,
            is_builtin: false,
        }).collect();
        let authz = authorizer(role_defs);
        let p = Principal {
            id: "nobody".into(),
            kind: pks_common::principal::PrincipalKind::User,
            tenant_id: None,
            roles: vec![],
            enabled: true,
        };
        let d = authz.authorize(&p, &ctx(DsqpOperation::Insert, &table)).unwrap();
        prop_assert!(matches!(d, AuthzDecision::Deny), "无角色必须 Deny");
    }

    /// 属性 5：决策确定性
    #[test]
    fn prop_decision_deterministic(
        roles in prop::collection::vec(
            (0u8..4, prop::collection::vec(arb_permission(), 0..4)), 0..4),
        principal in arb_principal(),
        table in "[ab]c",
    ) {
        let role_defs: Vec<Role> = roles.into_iter().map(|(i, perms)| Role {
            name: arb_role_name(i as usize),
            permissions: perms,
            is_builtin: false,
        }).collect();
        let authz = authorizer(role_defs);
        let c = ctx(DsqpOperation::Select, &table);
        let d1 = authz.authorize(&principal, &c).unwrap();
        let d2 = authz.authorize(&principal, &c).unwrap();
        prop_assert_eq!(format!("{d1:?}"), format!("{d2:?}"));
    }

    /// 属性 6：表覆盖语义——allow(Table t) 只放行 t 上的操作，其他表必须 Deny
    #[test]
    fn prop_table_scoping(granted in "[ab]c", requested in "[ab]c") {
        let allow_role = Role {
            name: "role0".into(),
            permissions: vec![Permission {
                privilege: Privilege::Insert,
                resource: Resource::Table(granted.clone()),
                grantable: true,
            }],
            is_builtin: false,
        };
        let authz = authorizer(vec![allow_role]);
        let p = Principal {
            id: "u".into(),
            kind: pks_common::principal::PrincipalKind::User,
            tenant_id: None,
            roles: vec!["role0".into()],
            enabled: true,
        };
        let d = authz.authorize(&p, &ctx(DsqpOperation::Insert, &requested)).unwrap();
        if granted == requested {
            prop_assert!(matches!(d, AuthzDecision::Allow), "授权表自身必须 Allow");
        } else {
            prop_assert!(matches!(d, AuthzDecision::Deny),
                "Table({granted}) 不得覆盖 {requested}");
        }
    }
}
