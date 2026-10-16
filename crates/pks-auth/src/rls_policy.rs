//! SQL 声明的行级安全策略（CREATE POLICY / DROP POLICY）—— 注册表与谓词求值。
//!
//! 分层契约（plan63 权限面收尾，2026-10-15）：
//! - **本文件（pks-auth）**：策略注册表 + **编译后谓词树**的存储与求值。
//!   不依赖 sqlparser——谓词树是自建 IR（`PolicyExpr`），任何入口（SQL 路由、
//!   DSQP admin API、测试）都可构造，注册表不绑死 SQL 方言。
//! - **编译桥**（pks-datafusion router 侧）：`sqlparser::ast::Expr`（USING 子句）
//!   → `PolicyExpr` 的翻译在 `pks-datafusion/src/router/route.rs`（sqlparser
//!   依赖只在那一层）。不支持的表达式形态在那里诚实拒绝（ValidationError），
//!   绝不静默放行。
//! - **强制点**：`pks-engine` 的 `RlsHook`（before_gate / before_gate_many）。
//!   构造时可注入 `Arc<SqlPolicyRegistry>`：表在注册表中有策略 → 按策略判定
//!   （多策略 OR 聚合的 `RowPredicate` 适配器在 pks-engine 侧——本 crate 不
//!   反向依赖 engine）；无策略 → 保持既有行为（静态注入策略 / AllowAll）。
//!
//! 语义对齐 PG 的关键简化（登记在设计上，非偷工）：
//! - **PERMISSIVE OR 语义**：同表多策略任一 Allow 即放行（PG permissive 策略
//!   并集）。RESTRICTIVE 策略本实现不接受——编译桥对 `AS RESTRICTIVE` 诚实
//!   拒绝（AND 语义需策略间交互记账，首版不碰）。
//! - **TO 子句**：策略可指定角色/用户集（空 = PUBLIC 全体）。principal 的
//!   `roles` 含任一指定角色，或 `id` 等于指定用户名，即命中策略受众；
//!   `CURRENT_USER`/`PUBLIC` 关键字按 PG 语义归一。
//! - **求值输入**：与 `RowPredicate` 契约一致——`(principal, owner)`。
//!   `owner` 是该行的 `_pks_owner` 值（`RowOwnerResolver` 解析）；谓词树里
//!   引用"行侧"只取 owner 值（本钩子路径不重读整行——O(1) 契约不破）。

use crate::principal::Principal;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;

// ── 谓词树 IR（编译产物；无 sqlparser 依赖）──────────────────────────

/// 谓词树中的"值来源"：行侧 owner 值 / 主体侧字段 / 常量。
#[derive(Debug, Clone, PartialEq)]
pub enum PolicyValue {
    /// 行的归属值（`_pks_owner`，由 RowOwnerResolver 解析）。
    RowOwner,
    /// 当前主体 id（`current_user` / `session_user`）。
    PrincipalId,
    /// 当前主体租户（principal.tenant_id；None → 求值时为 Null）。
    PrincipalTenant,
    /// 字符串/数字/布尔/NULL 常量。
    Literal(serde_json::Value),
}

impl PolicyValue {
    /// 求值：把值来源解析为具体 JSON 值（None = SQL NULL 语义）。
    fn resolve(&self, principal: &Principal, owner: Option<&serde_json::Value>) -> Option<serde_json::Value> {
        match self {
            PolicyValue::RowOwner => owner.cloned(),
            PolicyValue::PrincipalId => Some(serde_json::Value::String(principal.id.clone())),
            PolicyValue::PrincipalTenant => principal.tenant_id.clone().map(serde_json::Value::String),
            PolicyValue::Literal(v) => Some(v.clone()),
        }
    }
}

/// 比较操作（SQL 谓词常用面；NULL 参与比较 = false，SQL 三值逻辑的保守面）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyCmpOp {
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
}

/// 谓词树节点。
#[derive(Debug, Clone, PartialEq)]
pub enum PolicyExpr {
    /// 比较：left OP right。
    Cmp(PolicyValue, PolicyCmpOp, PolicyValue),
    /// left IS NULL / IS NOT NULL。
    IsNull(PolicyValue, bool),
    /// AND / OR（PG 策略是布尔表达式；短路求值）。
    And(Box<PolicyExpr>, Box<PolicyExpr>),
    Or(Box<PolicyExpr>, Box<PolicyExpr>),
    /// NOT。
    Not(Box<PolicyExpr>),
    /// 恒真 / 恒假（`USING (true)` / `(false)`；PG 常见形态）。
    Const(bool),
}

impl PolicyExpr {
    /// 求值（O(1) 纯函数，无 IO 无锁——RowPredicate 预编译契约）。
    pub fn eval(
        &self,
        principal: &Principal,
        owner: Option<&serde_json::Value>,
    ) -> bool {
        match self {
            PolicyExpr::Const(b) => *b,
            PolicyExpr::Not(e) => !e.eval(principal, owner),
            PolicyExpr::And(l, r) => l.eval(principal, owner) && r.eval(principal, owner),
            PolicyExpr::Or(l, r) => l.eval(principal, owner) || r.eval(principal, owner),
            PolicyExpr::IsNull(v, negated) => {
                let is_null = v.resolve(principal, owner).is_none();
                if *negated { !is_null } else { is_null }
            }
            PolicyExpr::Cmp(l, op, r) => {
                let (Some(l), Some(r)) = (l.resolve(principal, owner), r.resolve(principal, owner))
                else {
                    // NULL 参与比较 → false（保守面：宁拒不放）
                    return false;
                };
                cmp_json(&l, *op, &r).unwrap_or(false)
            }
        }
    }
}

/// JSON 值比较：字符串按字典序、数字按数值、同类型才可比（异型 = false）。
/// bool 只支持 Eq/NotEq。返回 None 表示类型不可比（按 false 收敛）。
fn cmp_json(l: &serde_json::Value, op: PolicyCmpOp, r: &serde_json::Value) -> Option<bool> {
    use serde_json::Value;
    let ord = match (l, r) {
        (Value::String(a), Value::String(b)) => Some(a.cmp(b)),
        (Value::Number(a), Value::Number(b)) => {
            if let (Some(a), Some(b)) = (a.as_f64(), b.as_f64()) {
                a.partial_cmp(&b)
            } else {
                None
            }
        }
        (Value::Bool(a), Value::Bool(b)) => Some(a.cmp(b)),
        _ => None, // 异型 / 数组 / 对象：不可比 → false（诚实，不猜语义）
    }?;
    Some(match op {
        PolicyCmpOp::Eq => ord == std::cmp::Ordering::Equal,
        PolicyCmpOp::NotEq => ord != std::cmp::Ordering::Equal,
        PolicyCmpOp::Lt => ord == std::cmp::Ordering::Less,
        PolicyCmpOp::LtEq => ord != std::cmp::Ordering::Greater,
        PolicyCmpOp::Gt => ord == std::cmp::Ordering::Greater,
        PolicyCmpOp::GtEq => ord != std::cmp::Ordering::Less,
    })
}

// ── 策略定义与注册表 ────────────────────────────────────────────────

/// 单条 SQL 声明的策略（CREATE POLICY 的编译产物）。
#[derive(Debug, Clone)]
pub struct SqlPolicyDef {
    /// 策略名（同表内唯一）。
    pub name: String,
    /// 适用表（归一化小写）。
    pub table: String,
    /// 策略受众（TO 子句归一：角色名/用户名集合；空集 = PUBLIC 全体）。
    pub to: Vec<String>,
    /// USING 编译产物。
    pub expr: PolicyExpr,
}

impl SqlPolicyDef {
    /// principal 是否在本策略受众内（TO 为空 = PUBLIC；id 命中或角色命中）。
    pub fn applies_to(&self, principal: &Principal) -> bool {
        if self.to.is_empty() {
            return true;
        }
        self.to.iter().any(|t| {
            *t == principal.id
                || principal
                    .roles
                    .iter()
                    .any(|r| r.eq_ignore_ascii_case(t))
        })
    }
}

/// SQL RLS 策略注册表（实例级；CREATE/DROP POLICY 落这里，RlsHook 读这里）。
///
/// 并发契约：parking_lot RwLock，读多写少（策略是 DDL 级低频操作，
/// 每行判定前 O(1) read-lock 取 Arc clone）。
#[derive(Default)]
pub struct SqlPolicyRegistry {
    inner: RwLock<HashMap<String, Vec<Arc<SqlPolicyDef>>>>,
}

impl SqlPolicyRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册策略。同表同名已存在 → Err（诚实拒绝，不做 REPLACE 语义）。
    pub fn create(&self, def: SqlPolicyDef) -> Result<(), String> {
        let mut g = self.inner.write();
        let list = g.entry(def.table.clone()).or_default();
        if list.iter().any(|p| p.name == def.name) {
            return Err(format!(
                "policy \"{}\" for table \"{}\" already exists",
                def.name, def.table
            ));
        }
        list.push(Arc::new(def));
        Ok(())
    }

    /// 删除策略；返回 false = 不存在（无 IF EXISTS 的 DROP 由调用方报错）。
    pub fn drop_policy(&self, table: &str, name: &str) -> bool {
        let mut g = self.inner.write();
        let Some(list) = g.get_mut(table) else {
            return false;
        };
        let before = list.len();
        list.retain(|p| p.name != name);
        let removed = list.len() != before;
        if list.is_empty() {
            // retain 后借用已结束（NLL：removed 已算完），可再借 g
            g.remove(table);
        }
        removed
    }

    /// 表级策略列表快照（无策略 = 空 Vec → 调用方按"无 RLS"处理）。
    pub fn policies_for(&self, table: &str) -> Vec<Arc<SqlPolicyDef>> {
        self.inner
            .read()
            .get(table)
            .cloned()
            .unwrap_or_default()
    }

    /// DROP TABLE 级联：清空该表全部策略。
    pub fn drop_table_policies(&self, table: &str) {
        self.inner.write().remove(table);
    }

    /// 策略总数（调试/测试）。
    pub fn len(&self) -> usize {
        self.inner.read().values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

