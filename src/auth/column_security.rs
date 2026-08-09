//! 列级安全（Column-Level Security）—— 按主体角色控制可见列。
//!
//! 与 `FieldSecurity`（schema 静态 hidden/sensitive）互补：
//! - `FieldSecurity`：schema 驱动，hidden=完全移除，sensitive=掩码
//! - `ColumnSecurity`：角色驱动，visible_roles=仅指定角色可见
//!
//! ## 设计
//!
//! 列安全策略是**显式注册**的（不依赖 schema 变更），适合：
//! - 等保/GDPR 场景：敏感列（如 salary、ssn）仅 admin/auditor 可见
//! - 多租户场景：不同角色看到不同的列子集
//!
//! ## 使用方式
//!
//! ```ignore
//! use pks_db::auth::column_security::{ColumnSecurity, ColumnSecurityPolicy};
//!
//! let mut policy = ColumnSecurityPolicy::new();
//! policy.allow_role("employees", "salary", "hr");
//! policy.allow_role("employees", "ssn", "admin");
//!
//! let security = ColumnSecurity::new(policy);
//! let filtered = security.filter_row(&mut row, "employees", &principal);
//! ```

use std::collections::{HashMap, HashSet};

use crate::auth::Principal;

/// 列安全策略：注册 `(table, column) -> allowed_roles`。
///
/// - `allowed_roles.is_empty()` = 所有已认证角色可见（默认）。
/// - 非空 = 仅持有列表中任一角色的主体可见。
/// - `super_admin` 始终可见所有列，不受策略限制。
#[derive(Debug, Clone, Default)]
pub struct ColumnSecurityPolicy {
    /// (table_name, column_name) -> allowed role names
    rules: HashMap<(String, String), Vec<String>>,
}

impl ColumnSecurityPolicy {
    /// 创建空策略（所有列对所有角色可见）。
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册一条规则：指定表的指定列仅允许特定角色可见。
    ///
    /// 同一 (table, column) 多次调用会追加角色（不覆盖）。
    pub fn allow_role(
        mut self,
        table: impl Into<String>,
        column: impl Into<String>,
        role: impl Into<String>,
    ) -> Self {
        self.rules
            .entry((table.into(), column.into()))
            .or_default()
            .push(role.into());
        self
    }

    /// 批量注册：同一表的多个列允许同一角色。
    pub fn allow_role_for_columns(
        mut self,
        table: impl Into<String>,
        role: impl Into<String>,
        columns: &[impl AsRef<str>],
    ) -> Self {
        let table = table.into();
        let role = role.into();
        for col in columns {
            self.rules
                .entry((table.clone(), col.as_ref().to_string()))
                .or_default()
                .push(role.clone());
        }
        self
    }

    /// 查询 (table, column) 的允许角色列表。
    ///
    /// 返回 `None` 表示该列无限制（所有角色可见）。
    /// 返回 `Some(&Vec<String>)` 表示仅列表中的角色可见。
    pub fn allowed_roles(&self, table: &str, column: &str) -> Option<&[String]> {
        self.rules
            .get(&(table.to_string(), column.to_string()))
            .map(|v| v.as_slice())
    }

    /// 返回策略覆盖的表名集合（用于调试/监控）。
    pub fn tables(&self) -> HashSet<&str> {
        self.rules.keys().map(|(t, _)| t.as_str()).collect()
    }

    /// 规则总数。
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// 是否为空策略（无任何列级限制）。
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
}

/// 列安全执行器。
///
/// 持有 `ColumnSecurityPolicy`，提供对响应数据的列过滤。
#[derive(Debug, Clone)]
pub struct ColumnSecurity {
    policy: ColumnSecurityPolicy,
}

impl ColumnSecurity {
    /// 创建执行器。
    pub fn new(policy: ColumnSecurityPolicy) -> Self {
        Self { policy }
    }

    /// 创建空策略执行器（不做任何列过滤）。
    pub fn permissive() -> Self {
        Self::new(ColumnSecurityPolicy::new())
    }

    /// 过滤单行：移除对当前主体不可见的列。
    ///
    /// - `super_admin` 可见所有列（策略不适用）。
    /// - 无策略规则（`allowed_roles.is_empty()`）的列对所有角色可见。
    /// - 策略规则非空且主体不匹配 → 移除该列。
    ///
    /// 返回移除的列名列表（用于审计/调试）。
    pub fn filter_row(
        &self,
        row: &mut HashMap<String, serde_json::Value>,
        table: &str,
        principal: &Principal,
    ) -> Vec<String> {
        if principal.is_super_admin() {
            return Vec::new(); // 超管不做列过滤
        }

        let mut removed = Vec::new();
        row.retain(|col, _| {
            match self.policy.allowed_roles(table, col) {
                None => true, // 无策略 = 所有角色可见
                Some(roles) if roles.is_empty() => true, // 空列表 = 所有角色可见
                Some(roles) => {
                    let allowed = principal.roles.iter().any(|r| roles.contains(r));
                    if !allowed {
                        removed.push(col.clone());
                    }
                    allowed
                }
            }
        });
        removed
    }

    /// 过滤响应数据（多行）。
    ///
    /// 对 `response.data` 的每一行调用 `filter_row`。
    /// 返回所有行中被移除的列名并集。
    pub fn filter_response(
        &self,
        response: &mut crate::protocol::DsqpResponse,
        principal: &Principal,
    ) -> Vec<String> {
        let table = response.table.clone();
        let mut all_removed = Vec::new();
        for row in &mut response.data {
            let removed = self.filter_row(row, &table, principal);
            all_removed.extend(removed);
        }
        all_removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn make_principal(roles: &[&str]) -> Principal {
        Principal {
            id: "test".into(),
            kind: crate::auth::PrincipalKind::User,
            tenant_id: None,
            roles: roles.iter().map(|s| s.to_string()).collect(),
            enabled: true,
        }
    }

    #[test]
    fn permissive_policy_removes_nothing() {
        let security = ColumnSecurity::permissive();
        let mut row = HashMap::new();
        row.insert("id".into(), Value::Number(1.into()));
        row.insert("secret".into(), Value::String("x".into()));

        let removed = security.filter_row(&mut row, "t", &make_principal(&[]));
        assert!(removed.is_empty(), "空策略不应移除任何列");
        assert_eq!(row.len(), 2);
    }

    #[test]
    fn super_admin_sees_all_columns() {
        let policy = ColumnSecurityPolicy::new()
            .allow_role("t", "salary", "hr")
            .allow_role("t", "ssn", "admin");
        let security = ColumnSecurity::new(policy);

        let mut row = HashMap::new();
        row.insert("id".into(), Value::Number(1.into()));
        row.insert("salary".into(), Value::Number(100.into()));
        row.insert("ssn".into(), Value::String("123".into()));

        let admin = Principal {
            id: "admin".into(),
            kind: crate::auth::PrincipalKind::User,
            tenant_id: None,
            roles: vec![crate::auth::rbac::BUILTIN_SUPER_ADMIN.to_string()],
            enabled: true,
        };
        let removed = security.filter_row(&mut row, "t", &admin);
        assert!(removed.is_empty(), "super_admin 不应被移除任何列");
        assert_eq!(row.len(), 3);
    }

    #[test]
    fn role_match_keeps_column() {
        let policy = ColumnSecurityPolicy::new()
            .allow_role("employees", "salary", "hr")
            .allow_role("employees", "name", "user");
        let security = ColumnSecurity::new(policy);

        let mut row = HashMap::new();
        row.insert("id".into(), Value::Number(1.into()));
        row.insert("salary".into(), Value::Number(100.into()));
        row.insert("name".into(), Value::String("Alice".into()));

        let hr = make_principal(&["hr"]);
        let removed = security.filter_row(&mut row, "employees", &hr);
        assert_eq!(removed, vec!["name".to_string()], "hr 不可见 name");
        assert_eq!(row.len(), 2);
        assert!(row.contains_key("salary"));
    }

    #[test]
    fn no_match_removes_column() {
        let policy = ColumnSecurityPolicy::new()
            .allow_role("t", "secret", "admin");
        let security = ColumnSecurity::new(policy);

        let mut row = HashMap::new();
        row.insert("id".into(), Value::Number(1.into()));
        row.insert("secret".into(), Value::String("x".into()));

        let user = make_principal(&["user"]);
        let removed = security.filter_row(&mut row, "t", &user);
        assert_eq!(removed, vec!["secret".to_string()]);
        assert_eq!(row.len(), 1);
    }

    #[test]
    fn filter_response_aggregates_removed() {
        let policy = ColumnSecurityPolicy::new()
            .allow_role("t", "ssn", "admin");
        let security = ColumnSecurity::new(policy);

        let mut response = crate::protocol::DsqpResponse {
            status: "success".into(),
            data: vec![
                {
                    let mut r = HashMap::new();
                    r.insert("id".into(), Value::Number(1.into()));
                    r.insert("ssn".into(), Value::String("123".into()));
                    r
                },
                {
                    let mut r = HashMap::new();
                    r.insert("id".into(), Value::Number(2.into()));
                    r.insert("ssn".into(), Value::String("456".into()));
                    r
                },
            ],
            table: "t".into(),
            operation: "select".into(),
            ..Default::default()
        };

        let user = make_principal(&["user"]);
        let removed = security.filter_response(&mut response, &user);
        assert_eq!(removed.len(), 2, "两行各移除一个 ssn");
        for row in &response.data {
            assert!(!row.contains_key("ssn"));
            assert!(row.contains_key("id"));
        }
    }

    /// 集成测试：DsqpExecutor + with_column_security + principal_context scope。
    ///
    /// 验证完整链路：注册列安全策略 → execute_select 在 principal scope 内
    /// 自动移除不可见列。
    #[tokio::test]
    async fn executor_select_filters_columns_by_role() {
        use crate::executor::DsqpExecutor;
        use crate::protocol::{DsqpOperation, DsqpRequest};
        use crate::storage::pks_backend::StorageBackend;
        use std::sync::Arc;

        // 构造内存存储 + executor
        let storage = Arc::new(crate::storage::BitcaskBackend::open_memory().unwrap());

        // 列安全策略：employees.salary 仅 hr 可见
        let policy = ColumnSecurityPolicy::new().allow_role("employees", "salary", "hr");
        let executor = DsqpExecutor::new(storage.clone()).with_column_security(ColumnSecurity::new(policy));

        // 注册实体 + 建表
        use crate::entity::EntityDef;
        use crate::entity::field::{FieldDef, FieldType};
        let entity = EntityDef {
            table_name: "employees".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "salary".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        executor.entity_graph.insert("employees".into(), entity.clone());
        storage.create_table(&entity).unwrap();

        // 插入一行
        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "employees".into(),
            data: serde_json::json!({"id": 1, "salary": 50000}),
            ..Default::default()
        };
        executor.execute(&insert_req).unwrap();

        // 以 user 角色查询 → salary 应被移除
        let user_principal = make_principal(&["user"]);
        let resp = crate::auth::principal_context::scope(Some(user_principal), async {
            let select_req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "employees".into(),
                ..Default::default()
            };
            executor.execute_select(&select_req).unwrap()
        })
        .await;

        assert_eq!(resp.data.len(), 1);
        assert!(
            !resp.data[0].contains_key("salary"),
            "user 角色不应看到 salary 列"
        );
        assert!(resp.data[0].contains_key("id"), "id 列应可见");
    }

    /// 集成测试：hr 角色查询 → salary 列应保留。
    #[tokio::test]
    async fn executor_select_keeps_columns_for_matching_role() {
        use crate::executor::DsqpExecutor;
        use crate::protocol::{DsqpOperation, DsqpRequest};
        use crate::storage::pks_backend::StorageBackend;
        use std::sync::Arc;

        let storage = Arc::new(crate::storage::BitcaskBackend::open_memory().unwrap());

        let policy = ColumnSecurityPolicy::new().allow_role("employees", "salary", "hr");
        let executor = DsqpExecutor::new(storage.clone()).with_column_security(ColumnSecurity::new(policy));

        use crate::entity::EntityDef;
        use crate::entity::field::{FieldDef, FieldType};
        let entity = EntityDef {
            table_name: "employees".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "salary".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        executor.entity_graph.insert("employees".into(), entity.clone());
        storage.create_table(&entity).unwrap();

        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "employees".into(),
            data: serde_json::json!({"id": 1, "salary": 50000}),
            ..Default::default()
        };
        executor.execute(&insert_req).unwrap();

        // hr 角色查询 → salary 应保留
        let hr_principal = make_principal(&["hr"]);
        let resp = crate::auth::principal_context::scope(Some(hr_principal), async {
            let select_req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "employees".into(),
                ..Default::default()
            };
            executor.execute_select(&select_req).unwrap()
        })
        .await;

        assert_eq!(resp.data.len(), 1);
        assert!(
            resp.data[0].contains_key("salary"),
            "hr 角色应看到 salary 列"
        );
    }
}
