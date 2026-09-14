//! RBAC 属性测试（proptest）：权限匹配、通配、授权决策顺序
//!
//! plan41 P2 扩面：auth-rbac 此前无 proptest，此为首组。

use std::sync::Arc;

use pks_auth::rbac::{
    AuthorizationContext, AuthzDecision, Authorizer, Permission, Privilege, Resource, Role,
    RbacAuthorizer, RoleRegistry,
};
use pks_auth::{Principal, PrincipalKind};
use pks_common::protocol_types::DsqpOperation;
use proptest::prelude::*;

/// 资源策略（TablePattern 用字面量构造，pattern 内容不进 regex 生成——
/// proptest string 策略是 regex 语法，`*xxx` 开头是非法 regex）
fn arb_resource() -> BoxedStrategy<Resource> {
    prop_oneof![
        1 => Just(Resource::Cluster),
        2 => "[a-z]+".prop_map(Resource::Table),
        2 => ("[a-z]+_".prop_map(|p| format!("{p}*"))).prop_map(Resource::TablePattern),
        1 => ("[a-z]+_".prop_map(|s| format!("*{s}"))).prop_map(Resource::TablePattern),
        1 => Just(Resource::TablePattern("exact_name".into())),
    ]
    .boxed()
}

/// 权限策略（RBAC 求值路径覆盖的 7 个映射内权限）
fn arb_privilege() -> BoxedStrategy<Privilege> {
    use Privilege::*;
    prop_oneof![
        1 => Just(Select),
        1 => Just(Insert),
        1 => Just(Update),
        1 => Just(Delete),
        1 => Just(Execute),
        1 => Just(Backup),
        1 => Just(TransactionControl),
    ]
    .boxed()
}

/// DSQP 操作策略（只取映射到 builtin_roles 已有权限的操作——Select/Insert/Update/Delete/
/// Backup/TransactionControl；Call/Saga/Execute 等虽被 from_operation 映射，但 builtin_roles
/// 暂未包含 Execute/Alter 等，这是 plan41 P2 已挂账的设计缺口）
fn arb_dsqp_operation_in_builtin_domain() -> BoxedStrategy<DsqpOperation> {
    use DsqpOperation::*;
    prop_oneof![
        1 => Just(Select),
        1 => Just(Insert),
        1 => Just(Update),
        1 => Just(Delete),
        1 => Just(Backup),
        1 => Just(Begin),
    ]
    .boxed()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// 属性 1：Resource::covers_table 语义正确（与 matches_pattern 独立重算对齐）
    #[test]
    fn prop_covers_table_semantics(resource in arb_resource(), table in "[a-z0-9_]{1,20}") {
        let covers = resource.covers_table(&table);
        match &resource {
            Resource::Cluster => prop_assert!(covers),
            Resource::Table(t) => prop_assert_eq!(covers, t == &table),
            Resource::TablePattern(pat) => {
                let expected = if let Some(suffix) = pat.strip_prefix('*') {
                    table.ends_with(suffix)
                } else if let Some(prefix) = pat.strip_suffix('*') {
                    table.starts_with(prefix)
                } else {
                    pat == &table
                };
                prop_assert_eq!(covers, expected);
            }
            // Tenant/Namespace/Column 资源不覆盖表（covers_table 返回 false 分支）
            _ => prop_assert!(!covers),
        }
    }

    /// 属性 3：deny > allow 决策顺序（同权限同表的显式 deny 必胜）
    #[test]
    fn prop_authz_deny_precedence(
        role_name in "[a-z]{3,8}",
        table in "[a-z0-9_]{1,20}",
        op in arb_dsqp_operation_in_builtin_domain(),
    ) {
        let needed = Privilege::from_operation(&op).expect("操作应映射到权限");
        let deny_role = Role {
            name: format!("{role_name}_deny"),
            permissions: vec![Permission {
                privilege: needed,
                resource: Resource::Table(table.clone()),
                grantable: false,
            }],
            is_builtin: false,
        };
        let allow_role = Role {
            name: role_name.clone(),
            permissions: vec![Permission {
                privilege: needed,
                resource: Resource::Table(table.clone()),
                grantable: true,
            }],
            is_builtin: false,
        };
        let registry = RoleRegistry::default();
        registry.register(deny_role);
        registry.register(allow_role);

        let authorizer = RbacAuthorizer::new(Arc::new(registry));
        let principal = Principal {
            id: "prop_user".into(),
            kind: PrincipalKind::User,
            tenant_id: None,
            roles: vec![format!("{role_name}_deny"), role_name],
            enabled: true,
        };
        let ctx = AuthorizationContext {
            operation: op,
            table,
            ..Default::default()
        };

        let decision = authorizer.authorize(&principal, &ctx).unwrap();
        prop_assert_eq!(decision, AuthzDecision::Deny);
    }

    /// 属性 4：禁用主体即时拒绝（enabled=false 无视一切授权）
    #[test]
    fn prop_disabled_principal_always_denied(
        table in "[a-z0-9_]{1,20}",
        op in arb_dsqp_operation_in_builtin_domain(),
    ) {
        let registry = RoleRegistry::default();
        let authorizer = RbacAuthorizer::new(Arc::new(registry));
        // 持超管角色但被禁用
        let principal = Principal {
            id: "banned".into(),
            kind: PrincipalKind::User,
            tenant_id: None,
            roles: vec![pks_common::principal::BUILTIN_SUPER_ADMIN.to_string()],
            enabled: false,
        };
        let ctx = AuthorizationContext {
            operation: op,
            table,
            ..Default::default()
        };
        let decision = authorizer.authorize(&principal, &ctx).unwrap();
        prop_assert_eq!(decision, AuthzDecision::Deny);
    }
}

/// 属性 2：from_operation 确定性（同操作重复求值映射稳定，不 panic）
/// 覆盖每个映射分支的代表操作（Some 分支 + None 分支）。
/// 注：映射权限（Execute/Backup 等）不必存在于 builtin_roles——builtin 是
/// 出厂默认角色而非权限全集，默认仅超管可执行 Agent/Backup 类操作是
/// fail-closed 设计（plan41 P2 台账挂账）。
#[test]
fn prop_from_operation_deterministic() {
    use DsqpOperation::*;
    let ops = [
        Select, Aggregate, ColumnarScan, VectorSearch, TextSearch, GraphMatch, KgQuery,
        Insert, BulkInsert, Upsert, GraphRagInsert, KgAddTriple, Update, AutoEmbed, Delete,
        Forget, DropTable, DropView, Call, Actuate, Remember, Saga, Pipeline, CamalTune,
        Backup, Restore, Begin, Commit, Rollback, Metrics, CreateView, Observe, Subscribe,
    ];
    for op in &ops {
        let a = Privilege::from_operation(op);
        let b = Privilege::from_operation(op);
        assert_eq!(a, b, "操作 {:?} 映射不稳定", op);
    }
}
