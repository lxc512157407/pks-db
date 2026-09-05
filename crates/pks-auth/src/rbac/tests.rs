//! rbac 单元测试（自 rbac.rs 内嵌 mod tests 平移，第二十二拆）。

use super::model::{BUILTIN_PUBLIC, BUILTIN_SUPER_ADMIN, BUILTIN_AGENT_SCOPED};
use super::*;
use crate::Principal;
use pks_common::error::PksError;
use pks_common::protocol_types::DsqpOperation;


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
