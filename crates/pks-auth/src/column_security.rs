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

use crate::Principal;

/// 列安全策略：注册 `(table, column) -> allowed_roles`。
///
/// - `allowed_roles.is_empty()` = 所有已认证角色可见（默认）。
/// - 非空 = 仅持有列表中任一角色的主体可见。
/// - `super_admin` 始终可见所有列，不受策略限制。
#[derive(Debug, Clone, Default)]
pub struct ColumnSecurityPolicy {
    /// (table_name, column_name) -> allowed role names
    rules: HashMap<(String, String), Vec<String>>,
    /// plan38 S3：条件脱敏规则（与角色门叠加：角色门先、谓词后）。
    conditional: Vec<ConditionalMask>,
}

impl ColumnSecurityPolicy {
    /// 创建空策略（所有列对所有角色可见）。
    pub fn new() -> Self {
        Self::default()
    }

    /// plan38 S3：注册条件脱敏规则（builder 风格）。
    pub fn with_conditional(mut self, mask: ConditionalMask) -> Self {
        self.conditional.push(mask);
        self
    }

    /// 注册一条规则：指定表的指定列仅允许特定角色可见。
    ///
    /// 同一 (table, column) 多次调用会追加角色（不覆盖）。
    ///
    /// 🔴-1 加固：空字符串角色名被拒绝（不写入规则）。原先 `allow_role("t","c","")`
    /// 会注册 `allowed_roles=[""]`——主体角色集永不含 `""`，导致该列对**所有**主体
    /// 不可见（误配成"拒绝所有"）。这里直接忽略空角色，避免配置脚枪。
    pub fn allow_role(
        mut self,
        table: impl Into<String>,
        column: impl Into<String>,
        role: impl Into<String>,
    ) -> Self {
        let table = table.into();
        let column = column.into();
        let r = role.into();
        if r.is_empty() {
            tracing::warn!(
                table = %table,
                column = %column,
                "ColumnSecurityPolicy.allow_role 收到空角色名，已忽略（避免误配成拒绝所有）"
            );
            return self;
        }
        self.rules.entry((table, column)).or_default().push(r);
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
        // 🔴-1 加固：空角色名直接忽略（同 allow_role），避免误配成拒绝所有。
        if role.is_empty() {
            tracing::warn!(
                table = %table,
                "allow_role_for_columns 收到空角色名，已忽略"
            );
            return self;
        }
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

    /// 是否为空策略（无任何列级限制——角色规则与 plan38 S3 条件脱敏
    /// 规则皆无；后者是 2026-08-27 S3 落地后补入判定的修正项）。
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty() && self.conditional.is_empty()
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

    /// 空策略判定——plan40 RLS 读侧迁出：executor 据此跳过 ColumnSecurityHook
    /// 注册（空策略 = filter_row 零移除，跳过注册与逐行 retain 语义等价且
    /// 零开销）。
    pub fn is_permissive(&self) -> bool {
        self.policy.is_empty()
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
                None => true,     // 无策略 = 所有角色可见
                Some([]) => true, // 空列表 = 所有角色可见
                Some(roles) => {
                    let allowed = principal.roles.iter().any(|r| roles.contains(r));
                    if !allowed {
                        removed.push(col.clone());
                    }
                    allowed
                }
            }
        });
        // plan38 S3：条件脱敏——角色门放行的列再按行数据求值谓词。
        // Remove 动作把列名记入 removed（与角色门同形态审计）；掩码动作
        // 值变形（列仍在，值脱敏）。
        let applicable: Vec<&ConditionalMask> = self
            .policy
            .conditional
            .iter()
            .filter(|c| c.table == table && row.contains_key(&c.column))
            .collect();
        for c in applicable {
            if !row_matches(row, &c.when) {
                continue;
            }
            match c.action {
                MaskAction::Remove => {
                    if row.remove(&c.column).is_some() {
                        removed.push(c.column.clone());
                    }
                }
                ref act => {
                    if let Some(v) = row.get(&c.column) {
                        row.insert(c.column.clone(), act.apply(v));
                    }
                }
            }
        }
        removed
    }

    /// 过滤响应数据（多行）。
    ///
    /// 对 `response.data` 的每一行调用 `filter_row`。
    /// 返回所有行中被移除的列名并集。
    pub fn filter_response(
        &self,
        response: &mut pks_common::protocol_types::DsqpResponse,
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

// ── plan38 S3：条件脱敏（ConditionalMask）──────────────────────────────

/// 脱敏动作。
#[derive(Debug, Clone, PartialEq)]
pub enum MaskAction {
    /// 整列移除（与既有角色门同形态）
    Remove,
    /// 掩码为固定占位（"***"）
    Mask,
    /// 部分保留：保留前 N 个字符，其余以 '*' 填充（N=0 即全掩码）
    Partial(usize),
}

impl MaskAction {
    fn apply(&self, value: &serde_json::Value) -> serde_json::Value {
        match self {
            MaskAction::Remove => value.clone(),
            MaskAction::Mask => serde_json::json!("***"),
            MaskAction::Partial(n) => match value.as_str() {
                Some(s) if s.len() > *n => {
                    let keep = &s[..*n];
                    let masked = "*".repeat(s.len() - *n);
                    serde_json::json!(format!("{keep}{masked}"))
                }
                Some(_) => serde_json::json!("***"),
                None => serde_json::json!("***"),
            },
        }
    }
}

/// 条件脱敏规则：谓词命中**当前行数据**时对该列执行脱敏。
///
/// - `when` = 现有 filter 谓词子集（`$eq/$ne/$in/$gt/$gte/$lt/$lte`，标量值）；
///   空 `when` = 无条件（恒命中，等价纯脱敏规则）；
/// - 角色门（既有 allowed_roles）优先：不可见的列直接移除，条件规则
///   只在角色门放行后叠加求值；
/// - 谓词字段不存在于行 = 不命中（fail-open on predicate——谓词缺字段
///   意味着规则作者的前提不成立，不脱敏；安全底线由角色门承担）。
#[derive(Debug, Clone)]
pub struct ConditionalMask {
    pub table: String,
    pub column: String,
    pub when: HashMap<String, serde_json::Value>,
    pub action: MaskAction,
}

/// 行级谓词求值（轻量实现，与 executor filter 语义对齐；auth 不依赖业务
/// crate 铁律——此处只支持标量比较子集）。
fn row_matches(row: &HashMap<String, serde_json::Value>, when: &HashMap<String, serde_json::Value>) -> bool {
    for (field, cond) in when {
        let Some(actual) = row.get(field) else {
            return false; // 前提字段缺失 = 规则不成立
        };
        let ok = match cond {
            serde_json::Value::Object(op) => {
                // 操作子形态：{"$gt": v, ...}（多键 AND）
                op.iter().all(|(opname, operand)| match opname.as_str() {
                    "$eq" => actual == operand,
                    "$ne" => actual != operand,
                    "$in" => operand
                        .as_array()
                        .is_some_and(|cands| cands.contains(actual)),
                    "$gt" | "$gte" | "$lt" | "$lte" => {
                        cmp_numeric_or_str(actual, operand, opname)
                    }
                    _ => false, // 未知操作子 = 不命中（保守）
                })
            }
            scalar => actual == scalar, // 裸值 = $eq
        };
        if !ok {
            return false;
        }
    }
    true
}

fn cmp_numeric_or_str(
    a: &serde_json::Value,
    b: &serde_json::Value,
    op: &str,
) -> bool {
    let (x, y) = match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x, y),
        _ => match (a.as_str(), b.as_str()) {
            (Some(x), Some(y)) => {
                return match op {
                    "$gt" => x > y,
                    "$gte" => x >= y,
                    "$lt" => x < y,
                    "$lte" => x <= y,
                    _ => false,
                };
            }
            _ => return false,
        },
    };
    match op {
        "$gt" => x > y,
        "$gte" => x >= y,
        "$lt" => x < y,
        "$lte" => x <= y,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn make_principal(roles: &[&str]) -> Principal {
        Principal {
            id: "test".into(),
            kind: crate::PrincipalKind::User,
            tenant_id: None,
            roles: roles.iter().map(|s| s.to_string()).collect(),
            enabled: true,
        }
    }

    /// 测试专用放行 Authorizer。
    ///
    /// 背景：🔴-18.99（2026-08-11, 614c28b0）起 dispatch_guard 无 Authorizer 时
    /// 对 DML fail-closed——本模块测试的 Insert 前置数据写入需要显式授权。
    /// 列安全测试只测 Select 列裁剪，授权语义与测试目标正交，全放行即可。
    struct TestAllowAllAuthorizer;

    impl crate::rbac::Authorizer for TestAllowAllAuthorizer {
        fn authorize(
            &self,
            _principal: &Principal,
            _ctx: &crate::rbac::AuthorizationContext,
        ) -> Result<crate::rbac::AuthzDecision, pks_common::error::PksError> {
            Ok(crate::rbac::AuthzDecision::Allow)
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
            kind: crate::PrincipalKind::User,
            tenant_id: None,
            roles: vec![crate::rbac::BUILTIN_SUPER_ADMIN.to_string()],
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
        let policy = ColumnSecurityPolicy::new().allow_role("t", "secret", "admin");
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
        let policy = ColumnSecurityPolicy::new().allow_role("t", "ssn", "admin");
        let security = ColumnSecurity::new(policy);

        let mut response = pks_common::protocol_types::DsqpResponse {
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

    /// 🔴-1 回归：空字符串角色名应被忽略，不应写入规则（避免误配成"拒绝所有"）。
    #[test]
    fn empty_role_name_is_ignored() {
        let policy = ColumnSecurityPolicy::new()
            .allow_role("t", "salary", "")
            .allow_role("t", "salary", "hr"); // 紧跟一个合法角色
        // 空角色被忽略，salary 只注册了 hr
        let roles = policy.allowed_roles("t", "salary").expect("应有规则");
        assert_eq!(roles.len(), 1, "空角色应被忽略，仅保留 hr");
        assert_eq!(roles[0], "hr");
    }

    /// 🔴-1 回归：allow_role_for_columns 同样忽略空角色名。
    #[test]
    fn empty_role_name_ignored_in_batch() {
        let policy = ColumnSecurityPolicy::new().allow_role_for_columns("t", "", &["a", "b"]);
        assert!(
            policy.allowed_roles("t", "a").is_none(),
            "空角色批量注册应整体忽略"
        );
        assert!(policy.allowed_roles("t", "b").is_none());
        assert!(policy.is_empty(), "空角色批量注册不应产生任何规则");
    }
}
