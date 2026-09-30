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
use std::sync::OnceLock;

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
                "ColumnSecurityPolicy.allow_role empty role name ignored (avoids deny-all misconfiguration)"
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
                "allow_role_for_columns empty role name ignored"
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

// ── P0-X2：进程级列安全策略（跨 crate 共享）────────────────────────────
//
// CTAS 物化路径在 `pks-datafusion` 的 Router 中执行，不持有 executor 的
// `ColumnSecurity`。为避免新建表落入受保护源列原始值，生产启动期由
// executor 的 `with_column_security`（唯一装配点，见 AGENTS.md）一次性写入
// 本进程级策略；Router 的 CTAS 路径据此裁定需丢弃的源列。Router 自身的
// `with_column_security` 字段优先，缺省回退到本全局。
static GLOBAL_COLUMN_SECURITY: OnceLock<ColumnSecurity> = OnceLock::new();

/// 写入进程级列安全策略（幂等：仅首次生效，重复调用被忽略）。
pub fn set_global_column_security(sec: ColumnSecurity) {
    let _ = GLOBAL_COLUMN_SECURITY.set(sec);
}

/// 读取进程级列安全策略（未配置返回 None）。
pub fn global_column_security() -> Option<&'static ColumnSecurity> {
    GLOBAL_COLUMN_SECURITY.get()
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

    /// 角色门判定：指定表的指定（源）列，当前主体是否可见。
    ///
    /// - `super_admin` 始终可见。
    /// - 无策略规则（None / 空列表）= 所有角色可见。
    /// - 角色门（既有 allowed_roles）优先于条件脱敏。
    ///
    /// 抽取为独立方法供 CTAS 物化前的"列丢弃"决策复用（plan40 P0-X2：
    /// 物化前按源列裁定，避免新建表落入受保护源列原始值）。
    pub fn role_allows(&self, table: &str, source_col: &str, principal: &Principal) -> bool {
        if principal.is_super_admin() {
            return true;
        }
        match self.policy.allowed_roles(table, source_col) {
            None | Some([]) => true,
            Some(roles) => principal.roles.iter().any(|r| roles.contains(r)),
        }
    }

    /// 限定符缺失（聚合输出/表达式列等无法解析源表）时的保守判定。
    ///
    /// 该列名在任一策略表受限且主体在**所有**受限表上均无可见角色 → 不可见；
    /// 只要在任一受限表上可见（或根本无表受限）→ 可见。跨表同名列场景下
    /// 宁可多留不误删——与 `role_allows`（有精确表名时按表裁定）互补。
    pub fn role_allows_unqualified(&self, source_col: &str, principal: &Principal) -> bool {
        if principal.is_super_admin() {
            return true;
        }
        let mut restricted = false;
        for table in self.policy.tables() {
            if let Some(roles) = self.policy.allowed_roles(table, source_col) {
                if roles.is_empty() {
                    continue; // 空列表 = 全角色可见，不构成受限
                }
                restricted = true;
                if principal.roles.iter().any(|r| roles.contains(r)) {
                    return true;
                }
            }
        }
        !restricted
    }

    /// 过滤单行：移除对当前主体不可见的列。
    ///
    /// - `super_admin` 可见所有列（策略不适用）。
    /// - 无策略规则（`allowed_roles.is_empty()`）的列对所有角色可见。
    /// - 策略规则非空且主体不匹配 → 移除该列。
    ///
    /// ## P0-X2 源列解析（P0-X2 修复核心）
    ///
    /// 列安全策略按**源列（base column）**注册（`allow_role(table, "salary", ..)`）。
    /// 但结果行按**输出列名**索引——`SELECT salary AS x` 的输出键是 `x`，
    /// 若只按输出键查策略会 MISS → 敏感值以别名泄露。故 `output_to_source`
    /// 提供 `输出列 -> 源列` 映射，过滤时按**源列**裁定策略，按**输出列**移除，
    /// 彻底堵住别名绕过。映射缺失时退化为按输出列名查（向后兼容）。
    ///
    /// 返回移除的列名列表（输出列名，用于审计/调试）。
    fn filter_row_impl(
        &self,
        row: &mut HashMap<String, serde_json::Value>,
        table: &str,
        principal: &Principal,
        output_to_source: Option<&HashMap<String, String>>,
    ) -> Vec<String> {
        if principal.is_super_admin() {
            return Vec::new(); // 超管不做列过滤
        }

        let mut removed = Vec::new();
        row.retain(|col, _| {
            let source = source_of(col, output_to_source);
            match self.policy.allowed_roles(table, source) {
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
        // 条件规则的列（c.column）按源列注册，需解析到结果行的实际输出键。
        let applicable: Vec<&ConditionalMask> = self
            .policy
            .conditional
            .iter()
            .filter(|c| c.table == table && output_key_of(&c.column, row, output_to_source).is_some())
            .collect();
        for c in applicable {
            let Some(target_col) = output_key_of(&c.column, row, output_to_source) else {
                continue;
            };
            if !row_matches(row, &c.when) {
                continue;
            }
            match c.action {
                MaskAction::Remove => {
                    if row.remove(&target_col).is_some() {
                        removed.push(target_col.clone());
                    }
                }
                ref act => {
                    if let Some(v) = row.get(&target_col) {
                        row.insert(target_col.clone(), act.apply(v));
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

    /// 过滤单行（向后兼容 3-参签名）：不提供输出→源映射，按输出列名查策略。
    pub fn filter_row(
        &self,
        row: &mut HashMap<String, serde_json::Value>,
        table: &str,
        principal: &Principal,
    ) -> Vec<String> {
        self.filter_row_impl(row, table, principal, None)
    }

    /// 过滤单行（P0-X2 源列解析版）：提供 `输出列 -> 源列` 映射，按源列裁定策略，
    /// 按输出列移除，堵住 `salary AS x` 别名绕过。供 `ColumnSecurityHook::on_result` 使用。
    pub fn filter_row_resolved(
        &self,
        row: &mut HashMap<String, serde_json::Value>,
        table: &str,
        principal: &Principal,
        output_to_source: Option<&HashMap<String, String>>,
    ) -> Vec<String> {
        self.filter_row_impl(row, table, principal, output_to_source)
    }
}

// ── P0-X2：输出列 → 源列 解析辅助 ─────────────────────────────────────
//
// 策略按源列（base column）注册；结果行按输出列名索引。以下辅助把二者对齐，
// 使别名投影（`salary AS x`）也能按源列 `salary` 裁定策略。

/// 解析输出列对应的源列名：映射命中取源列，否则退化为输出列本身。
fn source_of<'a>(output_col: &'a str, map: Option<&'a HashMap<String, String>>) -> &'a str {
    match map.and_then(|m| m.get(output_col)) {
        Some(src) => src.as_str(),
        None => output_col,
    }
}

/// 解析源列（策略注册键）在结果行中的实际输出键：
/// - 行内直接含该源列名 → 取它（非别名投影，输出键=源列）；
/// - 否则在映射中找 `输出列 -> 该源列` 的键，且该输出列确实在行内 → 取它（别名投影）。
/// - 都不在 → None（该源列未出现在结果中，规则不适用）。
fn output_key_of(
    source_col: &str,
    row: &HashMap<String, serde_json::Value>,
    map: Option<&HashMap<String, String>>,
) -> Option<String> {
    if row.contains_key(source_col) {
        return Some(source_col.to_string());
    }
    if let Some(m) = map {
        for (out, src) in m {
            if src == source_col && row.contains_key(out) {
                return Some(out.clone());
            }
        }
    }
    None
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
    /// 背景：🔴-18.99（2026-08-11, 614c28b0〔sha 验伪 2026-09-18〕）起 dispatch_guard 无 Authorizer 时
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

    /// P0-X2 回归：SQL 别名绕过列安全。
    ///
    /// `SELECT salary AS x FROM employees` 的结果行键是 `x`，但源列是 `salary`。
    /// 旧实现只按输出键查策略 → `x` 不匹配 `salary` 规则 → 敏感值以别名泄露。
    /// 修复后 `filter_row_resolved` 接收 `输出列 -> 源列` 映射，按源列裁定、按输出列移除，
    /// 别名不再能绕过。
    #[test]
    fn alias_bypass_closed_by_source_column_mapping() {
        let policy = ColumnSecurityPolicy::new().allow_role("employees", "salary", "hr");
        let security = ColumnSecurity::new(policy);

        // 输出列 "x" 实为源列 "salary"
        let mut row = HashMap::new();
        row.insert("id".into(), Value::Number(1.into()));
        row.insert("x".into(), Value::Number(100.into()));

        let user = make_principal(&["user"]);

        // 无映射（兼容旧 3 参路径）：x 不匹配 salary 规则 → 不移除（复现漏洞前提）
        let mut row_no_map = row.clone();
        let removed_no_map = security.filter_row(&mut row_no_map, "employees", &user);
        assert!(
            removed_no_map.is_empty(),
            "无映射时 x 不匹配 salary（复现旧漏洞前提）"
        );

        // 有输出->源映射：按源列 salary 裁定 → 移除输出列 x
        let mut out_to_src = HashMap::new();
        out_to_src.insert("x".to_string(), "salary".to_string());
        out_to_src.insert("id".to_string(), "id".to_string());
        let removed = security.filter_row_resolved(&mut row, "employees", &user, Some(&out_to_src));
        assert_eq!(
            removed,
            vec!["x".to_string()],
            "别名 x 应被识别为受保护的 salary 并移除"
        );
        assert!(row.contains_key("id"));
        assert!(!row.contains_key("x"));
    }

    /// P0-X2 回归：带映射且主体持有角色时，即便经别名也保留列。
    #[test]
    fn alias_with_role_keeps_column() {
        let policy = ColumnSecurityPolicy::new().allow_role("employees", "salary", "hr");
        let security = ColumnSecurity::new(policy);

        let mut row = HashMap::new();
        row.insert("x".into(), Value::Number(100.into()));
        let mut map = HashMap::new();
        map.insert("x".to_string(), "salary".to_string());

        let hr = make_principal(&["hr"]);
        let removed = security.filter_row_resolved(&mut row, "employees", &hr, Some(&map));
        assert!(removed.is_empty(), "hr 角色即使经别名也应保留 salary");
        assert!(row.contains_key("x"));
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

    // ── plan38 S3 条件脱敏（ConditionalMask/MaskAction/row_matches）──

    fn cond_rule(when: serde_json::Value, action: MaskAction) -> ConditionalMask {
        ConditionalMask {
            table: "employees".into(),
            column: "salary".into(),
            when: serde_json::from_value(when).expect("when 是 JSON 对象"),
            action,
        }
    }

    /// MaskAction::apply 三动作：Mask 占位 / Partial 前缀保留 / Partial 对短串与非字符串
    #[test]
    fn mask_action_apply_semantics() {
        // Mask → 固定 "***"
        assert_eq!(MaskAction::Mask.apply(&Value::String("secret".into())), Value::String("***".into()));
        assert_eq!(MaskAction::Mask.apply(&Value::Number(42.into())), Value::String("***".into()), "Mask 不挑类型");

        // Partial(2)：保留前 2 字符
        assert_eq!(
            MaskAction::Partial(2).apply(&Value::String("hello".into())),
            Value::String("he***".into())
        );
        // 契约：len()>n 才保留前缀，等于/小于全掩码
        assert_eq!(
            MaskAction::Partial(5).apply(&Value::String("hello".into())),
            Value::String("***".into()),
            "len==n 走全掩码分支（契约锁定）"
        );
        // Partial 对非字符串 → "***"
        assert_eq!(MaskAction::Partial(2).apply(&Value::Number(7.into())), Value::String("***".into()));
        // Remove 在 apply 中 clone（实际移除由 filter_row 处理）
        assert_eq!(MaskAction::Remove.apply(&Value::Number(1.into())), Value::Number(1.into()));
    }

    /// row_matches 谓词矩阵：裸值 $eq / $ne / $in / 数值与字符串比较 / 未知操作子保守拒绝 / 字段缺失不命中
    #[test]
    fn row_matches_predicate_matrix() {
        let row: HashMap<String, Value> = serde_json::from_value(serde_json::json!({
            "dept": "eng", "level": 5, "name": "alice"
        }))
        .unwrap();

        let m = |when: Value| -> bool {
            row_matches(&row, &serde_json::from_value::<HashMap<String, Value>>(when).unwrap())
        };

        // 裸值 = $eq
        assert!(m(serde_json::json!({"dept": "eng"})));
        assert!(!m(serde_json::json!({"dept": "ops"})));
        // $ne
        assert!(m(serde_json::json!({"dept": {"$ne": "ops"}})));
        // $in
        assert!(m(serde_json::json!({"dept": {"$in": ["eng", "ops"]}})));
        assert!(!m(serde_json::json!({"dept": {"$in": ["hr"]}})));
        // 数值比较
        assert!(m(serde_json::json!({"level": {"$gte": 5}})));
        assert!(!m(serde_json::json!({"level": {"$gt": 5}})));
        assert!(m(serde_json::json!({"level": {"$lt": 6}})));
        // 字符串比较（字典序）
        assert!(m(serde_json::json!({"name": {"$gt": "al"}})));
        assert!(m(serde_json::json!({"name": {"$lt": "b"}})));
        // 未知操作子 → 保守不命中
        assert!(!m(serde_json::json!({"dept": {"$regex": ".*"}})));
        // 字段缺失 → 规则不成立（fail-open on predicate 契约）
        assert!(!m(serde_json::json!({"ghost_field": "x"})));
        // 多条件 AND
        assert!(m(serde_json::json!({"dept": "eng", "level": {"$gte": 5}})));
        assert!(!m(serde_json::json!({"dept": "eng", "level": {"$lt": 5}})));
    }

    /// filter_row 条件脱敏端到端：Remove 记入 removed / 谓词不命中不动
    #[test]
    fn filter_row_conditional_remove_end_to_end() {
        // dept=ops 时 salary Remove
        let policy = ColumnSecurityPolicy::new()
            .with_conditional(cond_rule(serde_json::json!({"dept": "ops"}), MaskAction::Remove));
        let security = ColumnSecurity::new(policy);

        let mut hit: HashMap<String, Value> = serde_json::from_value(serde_json::json!({
            "id": 1, "dept": "ops", "salary": 100
        }))
        .unwrap();
        let removed = security.filter_row(&mut hit, "employees", &make_principal(&[]));
        assert_eq!(removed, vec!["salary".to_string()], "Remove 动作应记入 removed");
        assert!(!hit.contains_key("salary"), "命中行 salary 应被移除");

        let mut miss: HashMap<String, Value> = serde_json::from_value(serde_json::json!({
            "id": 2, "dept": "eng", "salary": 100
        }))
        .unwrap();
        let removed = security.filter_row(&mut miss, "employees", &make_principal(&[]));
        assert!(removed.is_empty(), "谓词不命中不脱敏");
        assert_eq!(miss.get("salary"), Some(&Value::Number(100.into())), "未命中行 salary 原样");
    }

    /// Mask 动作：列仍在、值变形；条件规则只对指定表生效
    #[test]
    fn filter_row_mask_action_keeps_column_with_masked_value() {
        let policy = ColumnSecurityPolicy::new()
            .with_conditional(cond_rule(serde_json::json!({}), MaskAction::Mask));
        let security = ColumnSecurity::new(policy);

        let mut row: HashMap<String, Value> = serde_json::from_value(serde_json::json!({
            "id": 1, "salary": 250
        }))
        .unwrap();
        let removed = security.filter_row(&mut row, "employees", &make_principal(&[]));
        assert!(removed.is_empty(), "Mask 不是 Remove，不进 removed 审计");
        assert_eq!(row.get("salary"), Some(&Value::String("***".into())), "列在值变形");
        assert!(row.contains_key("id"), "其他列不动");

        // 另一张表：条件规则不适用
        let mut other: HashMap<String, Value> = serde_json::from_value(serde_json::json!({
            "salary": 250
        }))
        .unwrap();
        security.filter_row(&mut other, "contractors", &make_principal(&[]));
        assert_eq!(other.get("salary"), Some(&Value::Number(250.into())), "他表不受规则影响");
    }

    /// 角色门优先于条件规则：不可见列直接移除，条件规则只在放行后叠加
    #[test]
    fn role_gate_takes_precedence_over_conditional() {
        // salary 仅 hr 可见；附加条件规则 dept=eng 时 Partial(1)
        let policy = ColumnSecurityPolicy::new()
            .allow_role("employees", "salary", "hr")
            .with_conditional(
                ConditionalMask {
                    table: "employees".into(),
                    column: "salary".into(),
                    when: serde_json::from_value(serde_json::json!({"dept": "eng"})).unwrap(),
                    action: MaskAction::Partial(1),
                },
            );
        let security = ColumnSecurity::new(policy);

        // 非 hr 主体：角色门直接移除（条件规则无论命中与否都看不到列）
        let mut row: HashMap<String, Value> = serde_json::from_value(serde_json::json!({
            "dept": "eng", "salary": 999
        }))
        .unwrap();
        let removed = security.filter_row(&mut row, "employees", &make_principal(&[]));
        assert_eq!(removed, vec!["salary".to_string()], "角色门先移除");
        assert!(!row.contains_key("salary"));

        // hr 主体 + 条件命中：角色门放行后条件脱敏 Partial(1) 叠加
        let mut row: HashMap<String, Value> = serde_json::from_value(serde_json::json!({
            "dept": "eng", "salary": " confidential"
        }))
        .unwrap();
        let removed = security.filter_row(&mut row, "employees", &make_principal(&["hr"]));
        assert!(removed.is_empty(), "角色放行不进 removed");
        assert_eq!(
            row.get("salary"),
            Some(&Value::String(" ************".into())),
            "Partial(1) 保留首字符其余掩码（13 字符=1+12 星）"
        );
    }

    /// with_conditional 使非空策略 is_empty=false（conditional 计入判空）
    #[test]
    fn is_empty_counts_conditional_rules() {
        let p0 = ColumnSecurityPolicy::new();
        assert!(p0.is_empty());

        let p1 = p0.clone().with_conditional(cond_rule(serde_json::json!({}), MaskAction::Mask));
        assert!(!p1.is_empty(), "仅 conditional 规则也应判非空");
        assert!(p1.allowed_roles("employees", "salary").is_none(), "角色规则确无");
    }

    // ── 2026-09-28 补缺：pks-auth 变异测试漏网算子补刀 ────────────────────
    //
    // 本轮(09-28) cargo-mutants 在 column_security.rs 漏网 10 个变异体，
    // 其中 9 个落在安全关键函数（is_permissive / role_allows / output_key_of /
    // cmp_numeric_or_str 字符串域 / 进程级全局策略）。这些变异体把授权判定
    // 篡改为"恒放行/恒拒绝"或别名解析错位，现有测试抓不到 —— 等于授权逻辑的
    // 真实盲点（executor 据此跳过安全钩子注册或放行越权列）。以下断言钉死正负例。

    /// 非空策略必须判为非 permissive（拒 `is_permissive -> true` 变异）。
    /// 否则 executor 的 `with_column_security` 会跳过 ColumnSecurityHook 注册 = 安全绕过。
    #[test]
    fn is_permissive_false_for_protected_policy() {
        let policy = ColumnSecurityPolicy::new().allow_role("t", "secret", "admin");
        let cs = ColumnSecurity::new(policy);
        assert!(
            !cs.is_permissive(),
            "含列限制策略的 is_permissive 必须为假（否则 executor 跳安全钩子注册）"
        );
    }

    /// role_allows：持有匹配角色（或 super_admin）在受保护列上必须可见。
    /// 拒 `role_allows -> false` 变异（恒拒绝会误伤合法主体）。
    #[test]
    fn role_allows_allows_matching_role() {
        let policy = ColumnSecurityPolicy::new().allow_role("t", "salary", "hr");
        let cs = ColumnSecurity::new(policy);

        let hr = make_principal(&["hr"]);
        assert!(
            cs.role_allows("t", "salary", &hr),
            "持有 hr 应可见 salary（拒 role_allows->false）"
        );

        let admin = Principal {
            id: "admin".into(),
            kind: crate::PrincipalKind::User,
            tenant_id: None,
            roles: vec![crate::rbac::BUILTIN_SUPER_ADMIN.to_string()],
            enabled: true,
        };
        assert!(
            cs.role_allows("t", "salary", &admin),
            "super_admin 恒可见受保护列（兜底 role_allows->false）"
        );
    }

    /// role_allows：缺角色主体在受保护列上必须被拒；无策略列默认可见。
    /// 拒 `role_allows -> true` 变异（恒放行 = 越权泄露）。
    #[test]
    fn role_allows_denies_nonmatching_role() {
        let policy = ColumnSecurityPolicy::new().allow_role("t", "salary", "hr");
        let cs = ColumnSecurity::new(policy);

        let user = make_principal(&["user"]);
        assert!(
            !cs.role_allows("t", "salary", &user),
            "缺 hr 角色应被拒（拒 role_allows->true）"
        );
        // 无策略列：所有角色可见
        assert!(
            cs.role_allows("t", "public", &make_principal(&[])),
            "无策略列默认可见"
        );
    }

    /// output_key_of：源列命中且输出键在行内才解析；源列命中但输出键不在行内必须 None。
    /// 拒 `&& -> ||`（漏网 #6）与 `== -> !=`（漏网 #7）变异。
    #[test]
    fn output_key_of_source_match_requires_row_presence() {
        // 正常别名：源列 salary 命中且输出键 x 在行内 → Some("x")（钉死 ==→!=）
        let mut row = HashMap::new();
        row.insert("x".into(), Value::Number(1.into()));
        let mut map = HashMap::new();
        map.insert("x".into(), "salary".into());
        assert_eq!(
            output_key_of("salary", &row, Some(&map)),
            Some("x".to_string()),
            "源列命中且输出键在行内应解析为 x"
        );

        // 源列命中但输出键不在行内 → None（钉死 &&→||）
        let mut row2 = HashMap::new();
        row2.insert("other".into(), Value::Number(1.into()));
        let mut map2 = HashMap::new();
        map2.insert("ghost".into(), "salary".into());
        assert_eq!(
            output_key_of("salary", &row2, Some(&map2)),
            None,
            "源列命中但输出键不在行内必须 None（拒绝 &&→|| 变异）"
        );
    }

    /// cmp_numeric_or_str 字符串域相等边界（此前缺失，致 $lte 臂 3 个变异漏网）：
    /// 相等时 $lte 真、$lt 假；正常序 $lt/$lte 真、反向假。
    #[test]
    fn cmp_string_domain_equal_boundary() {
        let a = Value::String("apple".into());
        let a2 = Value::String("apple".into());
        let b = Value::String("banana".into());
        // 相等边界
        assert!(cmp_numeric_or_str(&a, &a2, "$lte"), "相等时 $lte 真");
        assert!(!cmp_numeric_or_str(&a, &a2, "$lt"), "相等时 $lt 假");
        // 正常序
        assert!(cmp_numeric_or_str(&a, &b, "$lt"));
        assert!(cmp_numeric_or_str(&a, &b, "$lte"));
        // 反向序
        assert!(!cmp_numeric_or_str(&b, &a, "$lt"));
        assert!(!cmp_numeric_or_str(&b, &a, "$lte"));
    }

    /// 进程级策略读写回环（拒 `global_column_security -> None` /
    /// `set_global_column_security -> ()` 变异）。OnceLock 进程级：无论是否首个
    /// 设置者，get 都必须返回 Some（确定性，不依赖测试顺序）。
    #[test]
    fn global_column_security_roundtrip() {
        let cs = ColumnSecurity::permissive();
        let _ = set_global_column_security(cs); // 幂等：已设置则忽略（生产路径可能先设）
        assert!(
            global_column_security().is_some(),
            "global_column_security 应读回已注册策略（拒 get->None / set->() 变异）"
        );
    }
}

#[cfg(test)]
mod cmp_killer_tests {
    use super::cmp_numeric_or_str;
    use serde_json::Value;

    /// 变异杀手（2026-09-26，mutants 出账 cmp_numeric_or_str 10 幸存者）：
    /// 四算子 × 数值/字符串双分型全矩阵 + 边界（相等时的 gte/lte）+ 混型
    /// （数字 vs 字符串）false + 未知算子 false。任何比较符翻转/分支错位即炸。
    #[test]
    fn cmp_numeric_or_str_full_matrix() {
        let n5 = Value::from(5);
        let n10 = Value::from(10);
        // 数值域
        assert!(cmp_numeric_or_str(&n5, &n10, "$lt"));
        assert!(cmp_numeric_or_str(&n5, &n10, "$lte"));
        assert!(!cmp_numeric_or_str(&n5, &n10, "$gt"));
        assert!(!cmp_numeric_or_str(&n5, &n10, "$gte"));
        // 对称
        assert!(cmp_numeric_or_str(&n10, &n5, "$gt"));
        assert!(cmp_numeric_or_str(&n10, &n5, "$gte"));
        assert!(!cmp_numeric_or_str(&n10, &n5, "$lt"));
        // 相等边界：gte/lte 真、gt/lt 假
        assert!(cmp_numeric_or_str(&n5, &Value::from(5), "$gte"));
        assert!(cmp_numeric_or_str(&n5, &Value::from(5), "$lte"));
        assert!(!cmp_numeric_or_str(&n5, &Value::from(5), "$gt"));
        assert!(!cmp_numeric_or_str(&n5, &Value::from(5), "$lt"));
        // 浮点走数值域（F64 解析）
        assert!(cmp_numeric_or_str(&Value::from(5.5), &n5, "$gt"));
        assert!(cmp_numeric_or_str(&Value::from(4.5), &n5, "$lt"));

        // 字符串域（字典序）
        let sa = Value::String("apple".into());
        let sb = Value::String("banana".into());
        assert!(cmp_numeric_or_str(&sa, &sb, "$lt"));
        assert!(cmp_numeric_or_str(&sb, &sa, "$gt"));
        assert!(cmp_numeric_or_str(&sa, &Value::String("apple".into()), "$gte"));
        assert!(!cmp_numeric_or_str(&sa, &Value::String("apple".into()), "$gt"));

        // 分型是 JSON 类型不是词法：Value::String("10").as_f64()=None →
        // "10" vs 5 混型（串 vs 数）双 false，不走字典序
        assert!(!cmp_numeric_or_str(&Value::String("10".into()), &n5, "$gt"));
        assert!(!cmp_numeric_or_str(&n5, &Value::String("10".into()), "$gt"));
        // 双数字串才走字典序："10" < "5"（字符 '1'<'5'）
        assert!(cmp_numeric_or_str(&Value::String("10".into()), &Value::String("5".into()), "$lt"));

        // 混型（一方数字一方非数字串）→ false
        assert!(!cmp_numeric_or_str(&n5, &Value::String("abc".into()), "$gt"));
        assert!(!cmp_numeric_or_str(&Value::String("abc".into()), &n5, "$lt"));

        // 未知算子 → false
        assert!(!cmp_numeric_or_str(&n5, &n10, "$eq"));
        assert!(!cmp_numeric_or_str(&sa, &sb, "$ne"));

        // null/bool 不入任何域 → false
        assert!(!cmp_numeric_or_str(&Value::Null, &n5, "$lt"));
        assert!(!cmp_numeric_or_str(&Value::Bool(true), &n5, "$gt"));
    }
}

#[cfg(test)]
mod policy_killer2 {
    use super::*;

    /// 补刀（2026-09-26）：tables()/len()/is_permissive()/allow_role_for_columns。
    #[test]
    fn killer_policy_accessors() {
        let p = ColumnSecurityPolicy::default()
            .allow_role_for_columns("orders", "intern", &["salary"]);
        assert!(p.tables().contains("orders"), "tables 含规则表");
        assert_eq!(p.len(), 1, "一条规则");
        let empty = ColumnSecurityPolicy::default();
        assert!(empty.tables().is_empty(), "空策略无表");
        assert_eq!(empty.len(), 0, "空策略 len=0");
    }

    /// 补刀：cmp 数值域 `<=`/`>` 臂（幸存的 L331/332）。
    #[test]
    fn killer_cmp_remaining_arms() {
        let a = serde_json::Value::from(3);
        let b = serde_json::Value::from(7);
        assert!(cmp_numeric_or_str(&a, &b, "$lte"));
        assert!(!cmp_numeric_or_str(&b, &a, "$lte"));
        assert!(cmp_numeric_or_str(&b, &a, "$gt"));
        assert!(!cmp_numeric_or_str(&a, &b, "$gt"));
    }
}

#[cfg(test)]
mod rowmatch_killer {
    use super::*;

    /// 终批补刀（2026-09-26）：row_matches 算子臂全矩阵 + 前提字段缺失。
    #[test]
    fn killer_row_matches_operator_matrix() {
        let row = |v: i64| HashMap::from([("age".to_string(), serde_json::Value::from(v))]);
        let m = |cond: serde_json::Value| HashMap::from([("age".to_string(), cond)]);
        use serde_json::json;
        // $eq / $ne
        assert!(row_matches(&row(5), &m(json!({"$eq": 5}))));
        assert!(!row_matches(&row(5), &m(json!({"$eq": 6}))));
        assert!(row_matches(&row(5), &m(json!({"$ne": 6}))));
        assert!(!row_matches(&row(5), &m(json!({"$ne": 5}))));
        // $in / $nin
        assert!(row_matches(&row(5), &m(json!({"$in": [4, 5]}))));
        assert!(!row_matches(&row(5), &m(json!({"$in": [4]}))));
        // 前提字段缺失 = 不成立
        let empty: HashMap<String, serde_json::Value> = HashMap::new();
        assert!(!row_matches(&empty, &m(json!({"$eq": 5}))), "缺字段 false");
        // 非对象 cond：直接等值
        assert!(row_matches(&row(5), &m(json!(5))), "裸值等值");
        // is_permissive：空策略真 / 有规则假
        let cs = ColumnSecurity::new(ColumnSecurityPolicy::default());
        assert!(cs.is_permissive());
    }

    /// 终批补刀：cmp 的 <=/>/MatchArm 剩余臂（负数域 + 相等边界再钉）。
    #[test]
    fn killer_cmp_negative_domain() {
        let a = serde_json::Value::from(-3);
        let zero = serde_json::Value::from(0);
        assert!(cmp_numeric_or_str(&a, &zero, "$lt"), "-3 < 0");
        assert!(cmp_numeric_or_str(&zero, &a, "$gt"), "0 > -3");
        assert!(cmp_numeric_or_str(&a, &serde_json::Value::from(-3), "$lte"), "自等 lte");
        assert!(!cmp_numeric_or_str(&a, &serde_json::Value::from(-3), "$gt"), "自等非 gt");
    }
}
