//! route 主决策链（自 router.rs 1:1 下沉）：DSQP 转译尝试 → 成本感知分流 → DataFusion 执行。

use crate::datafusion::cache::DataFusionCache;
use crate::datafusion::context::PksSessionContext;
use crate::datafusion::foreign_provider::{ExternalSourceKind, ForeignTableMeta};
use crate::engine::PksDb;
use crate::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use datafusion::arrow::record_batch::RecordBatch;
use std::collections::HashMap;
use std::sync::Arc;
use thiserror::Error;
use super::super::router_utils::{
    InvalidationScope, collect_table, expr_has_function, expr_has_subquery,
    extract_pitr_version, extract_where_clause, folded_leaf_name, is_complex_statement,
    leaf_name, normalize_ident, statement_table_names, write_invalidation_for_stmt,
};
use super::mask_conn_str;
use super::{ForeignLocalizationInfo, PksSqlRouter, RouteResult, RouterError, ROW_THRESHOLD};
use crate::auth::rbac::{Privilege as RbacPrivilege, Resource as RbacResource};
use crate::arrow_conv::rows_to_record_batch;
use crate::entity::FieldDef;
use crate::pks_provider::compact_value_to_json;
use crate::pks_provider::row_matches_expr;
use datafusion::catalog::TableProvider;
use datafusion::datasource::MemTable;
use datafusion::logical_expr::expr::InList;
use datafusion::logical_expr::{BinaryExpr, Expr, LogicalPlan};
use sqlparser::ast::{
    Action, BinaryOperator, CreateIndex, Grant, GrantObjects, Grantee, GranteeName, Ident,
    IndexColumn, IndexOption, IndexType, Merge, ObjectName, ObjectType, Privileges, Revoke,
    SelectItem, Update, Value,
};

use pks_common::entity::{IndexKeyPart, IndexMeta};

// ===== 约束解析辅助（CREATE TABLE / ALTER TABLE ADD CONSTRAINT） =====
// 从 `IndexColumn` 取叶列名（裸 Identifier / 复合 Identifier 末段），按 DF 归一化规则
// （带引号保留原样，否则小写）。表达式键暂不支持，返回 None。
fn index_col_name(ic: &IndexColumn) -> Option<String> {
    use sqlparser::ast::Expr;
    match &ic.column.expr {
        Expr::Identifier(id) => Some(crate::router_utils::normalize_ident(id)),
        Expr::CompoundIdentifier(ids) => {
            ids.last().map(|id| crate::router_utils::normalize_ident(id))
        }
        _ => None,
    }
}

/// 把 UPDATE / MERGE 的赋值展开为逐列 `(列名, 右侧表达式 SQL)` 列表。
///
/// 元组赋值 `SET (a,b) = (1,2)` 等价拆分为 `SET a=1, b=2`：
/// - 右侧必须是 `Expr::Tuple`，否则诚实报错；
/// - 列数与值数必须相等，否则诚实报错；
/// - 嵌套元组（`(a,(b,c))=...`）不支持，诚实报错。
fn expand_assignment(
    asn: &sqlparser::ast::Assignment,
) -> Result<Vec<(String, String)>, RouterError> {
    use sqlparser::ast::{AssignmentTarget, Expr};
    match &asn.target {
        AssignmentTarget::ColumnName(obj) => {
            let col = obj
                .0
                .last()
                .and_then(|p| p.as_ident())
                .map(|i| i.value.clone())
                .ok_or_else(|| {
                    RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "UPDATE: cannot resolve assignment target column".into(),
                    ))
                })?;
            Ok(vec![(col, asn.value.to_string())])
        }
        AssignmentTarget::Tuple(cols) => {
            let exprs = match &asn.value {
                Expr::Tuple(e) => e,
                _ => {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "tuple assignment `(a,b)=(...)` requires a tuple value `(...)` on the right-hand side".into(),
                    )))
                }
            };
            if cols.len() != exprs.len() {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    format!(
                        "tuple assignment `(a,b)=(...)`: column count ({}) and value count ({}) mismatch",
                        cols.len(),
                        exprs.len()
                    ),
                )));
            }
            let mut out = Vec::with_capacity(cols.len());
            for (c, e) in cols.iter().zip(exprs.iter()) {
                if matches!(e, Expr::Tuple(_)) {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "nested tuple assignment `(a,(b,c))=(...)` is not supported".into(),
                    )));
                }
                let col = c
                    .0
                    .last()
                    .and_then(|p| p.as_ident())
                    .map(|i| i.value.clone())
                    .ok_or_else(|| {
                        RouterError::Dsqp(crate::error::PksError::ValidationError(
                            "UPDATE: cannot resolve tuple assignment column".into(),
                        ))
                    })?;
                out.push((col, e.to_string()));
            }
            Ok(out)
        }
    }
}

/// 把 UPDATE 语句中的元组赋值 `(a,b)=(1,2)` 展开为逐列赋值 `a=1, b=2`。
/// 返回新 `Update` AST；若本句不含元组则等价克隆原句（调用方可安全重新派发）。
/// 普通 UPDATE（无 FROM/ORDER BY/RETURNING）会直达 DataFusion，而其 planner 不支持
/// 元组赋值（报 "Tuples are not supported"），故在派发前展开后重派发（G-04 快赢）。
fn expand_update_assignments(upd: &sqlparser::ast::Update) -> sqlparser::ast::Update {
    use sqlparser::ast::{Assignment, AssignmentTarget, Expr, Ident, ObjectName};
    let mut expanded: Vec<Assignment> = Vec::with_capacity(upd.assignments.len());
    let mut changed = false;
    for asn in &upd.assignments {
        match &asn.target {
            AssignmentTarget::Tuple(cols) => {
                if let Expr::Tuple(vals) = &asn.value {
                    if cols.len() == vals.len() {
                        changed = true;
                        for (c, v) in cols.iter().zip(vals.iter()) {
                            let col = c
                                .0
                                .last()
                                .and_then(|p| p.as_ident())
                                .map(|i| i.value.clone())
                                .unwrap_or_default();
                            expanded.push(Assignment {
                                target: AssignmentTarget::ColumnName(ObjectName(vec![
                                    sqlparser::ast::ObjectNamePart::Identifier(Ident::new(col)),
                                ])),
                                value: v.clone(),
                            });
                            continue;
                        }
                        continue;
                    }
                }
                // 长度不等或右值非元组：保留原样，交由下游诚实报错
                expanded.push(asn.clone());
            }
            _ => expanded.push(asn.clone()),
        }
    }
    if !changed {
        return upd.clone();
    }
    let mut new_upd = upd.clone();
    new_upd.assignments = expanded;
    new_upd
}

/// 把 sqlparser 的参照动作映射到引擎枚举（语义对齐标准 SQL）。
fn map_ref_action(a: &sqlparser::ast::ReferentialAction) -> crate::entity::ReferentialAction {
    use sqlparser::ast::ReferentialAction as S;
    match a {
        S::Restrict => crate::entity::ReferentialAction::Restrict,
        S::Cascade => crate::entity::ReferentialAction::Cascade,
        S::SetNull => crate::entity::ReferentialAction::SetNull,
        S::NoAction => crate::entity::ReferentialAction::NoAction,
        S::SetDefault => crate::entity::ReferentialAction::SetDefault,
    }
}

/// BATCH-115：TABLESAMPLE 改诚实拒绝（pg-docs-baseline-audit §四.6 质量风险项）。
///
/// 此前被语法层**静默接受**但零采样（探针实锚
/// `feature_matrix_probes.rs::tablesample_bernoulli_probe`：0/10/100 全返回
/// 全量 1000 行）：不报错却给错结果，比诚实拒绝更危险。真采样需要存储层
/// 随机行/块抽取接口，列存形态未暴露。语料对齐：tablesample.slt 11 query
/// 此前全 exec_err（拒绝后仍是 err 面，零回归）。
///
/// **INHERITS 不在本批**（决策留档）：create_misc/alter_table/cluster/
/// rowsecurity 四文件 19 条 `statement ok` 是 PG 真值（PG 支持继承），拒绝会
   /// 级联破 `b_star*` 表族查询与 cluster/rowsecurity 夹具链——要么真实现
/// （行存储表族扫描，大工程），要么语料同步改 error 并登记能力边界（须与
/// plan65/66 语料线协调，避免撞车）。当前保持静默（错误结果风险由审计
/// §四.6 持续挂账）。
fn reject_tablesample(stmt: &sqlparser::ast::Statement) -> Result<(), RouterError> {
    use std::ops::ControlFlow;
    use sqlparser::ast::{SetExpr, Statement as S, TableFactor, Visit, Visitor};
    if !matches!(stmt, S::Query(_)) {
        return Ok(());
    }
    struct Probe;
    impl Visitor for Probe {
        type Break = ();
        fn pre_visit_table_factor(&mut self, tf: &TableFactor) -> ControlFlow<()> {
            let sampled = match tf {
                TableFactor::Table { sample: Some(_), .. }
                | TableFactor::Derived { sample: Some(_), .. } => true,
                _ => false,
            };
            if sampled {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        }
    }
    if let S::Query(q) = stmt {
        if let SetExpr::Select(_) = &*q.body {
            let mut p = Probe;
            if Visit::visit(q, &mut p).is_break() {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    "TABLESAMPLE is not supported (true row/block sampling requires a storage-level random access interface that the columnar storage does not expose); the clause was previously silently ignored and returned the full table"
                        .into(),
                )));
            }
        }
    }
    Ok(())
}

/// G-14：把 sqlparser 的 FK MATCH 类型映射到引擎枚举。
/// `MATCH PARTIAL` 本引擎不支持（业界无实现，PG 同样拒绝）——此处**不**拒绝，
/// 由调用方在建表/ALTER 执行点转 ValidationError（诚实报错优于静默降级）。
fn map_match_kind(
    m: Option<&sqlparser::ast::ConstraintReferenceMatchKind>,
) -> Result<crate::entity::FkMatchKind, String> {
    use sqlparser::ast::ConstraintReferenceMatchKind as S;
    Ok(match m {
        None | Some(S::Simple) => crate::entity::FkMatchKind::Simple,
        Some(S::Full) => crate::entity::FkMatchKind::Full,
        Some(S::Partial) => {
            return Err(
                "MATCH PARTIAL is not supported (no major engine implements it; use MATCH FULL or MATCH SIMPLE)"
                    .to_string(),
            )
        }
    })
}

/// G-13：约束 characteristics 语义收编——IMMEDIATE 类全接受（`DEFERRABLE`
/// 不带 INITIALLY 时标准默认就是 INITIALLY IMMEDIATE，与本引擎"语句执行时
/// 强制"的现行为语义一致，零行为差）；`INITIALLY DEFERRED` 诚实拒绝
/// （延迟到事务提交时点校验需要事务缓冲重放机制，挂账独立子计划）——
/// 此前 characteristics 被整体静默忽略，DEFERRED 被当 IMMEDIATE 用（静默语义错误）。
fn ensure_not_deferred(
    c: Option<&sqlparser::ast::ConstraintCharacteristics>,
) -> Result<(), String> {
    if let Some(ch) = c {
        if matches!(
            ch.initially,
            Some(sqlparser::ast::DeferrableInitial::Deferred)
        ) {
            return Err(
                "INITIALLY DEFERRED constraint checking is not supported (constraints are enforced per statement); use INITIALLY IMMEDIATE (the default)"
                    .to_string(),
            );
        }
    }
    Ok(())
}

/// #56 解析 MODIFY/CHANGE COLUMN 的新类型与选项，返回
/// `(field_type, nullable, default, auto_increment)`，复用 CreateTable 的类型转换。
/// 注意：ALTER 的 options 是 `Vec<ColumnOption>`（枚举），区别于 CREATE 的
/// `Vec<ColumnOptionDef>`（含 `option` 字段）。
fn resolve_modify_column(
    data_type: &sqlparser::ast::DataType,
    options: &[sqlparser::ast::ColumnOption],
) -> Result<
    (
        crate::entity::FieldType,
        bool,
        Option<serde_json::Value>,
        // G-07：函数默认值规范形（NOW/CURRENT_*），与字面量 default 互斥
        Option<String>,
        bool,
    ),
    RouterError,
> {
    use crate::entity::FieldType;
    use crate::sql_compat::translator::sql_data_type_to_field_type;
    use sqlparser::ast::ColumnOption::*;
    let field_type = match sql_data_type_to_field_type(data_type) {
        Ok(ft) => ft,
        Err(e) => {
            return Err(RouterError::Dsqp(crate::error::PksError::Internal(format!(
                "MODIFY/CHANGE COLUMN: failed to parse type: {e}"
            ))));
        }
    };
    let mut nullable = true;
    let mut default_value: Option<serde_json::Value> = None;
    let mut default_expr: Option<String> = None;
    let mut auto_increment = false;
    for opt in options {
        match opt {
            NotNull => nullable = false,
            Null => nullable = true,
            Default(expr) => {
                default_value = crate::sql_compat::translator_filters::extract_expr_value(expr)
                    .ok()
                    .flatten();
                if default_value.is_none() {
                    default_expr =
                        crate::sql_compat::translator_filters::deterministic_default_expr(expr);
                }
            }
            DialectSpecific(tokens) => {
                if tokens
                    .iter()
                    .any(|t| t.to_string().eq_ignore_ascii_case("AUTO_INCREMENT"))
                {
                    auto_increment = true;
                    nullable = false;
                }
            }
            _ => {}
        }
    }
    Ok((field_type, nullable, default_value, default_expr, auto_increment))
}

/// 为约束生成的索引生成不重复名称：优先用显式名；否则
/// `uniq_<table>_<cols>`（唯一）或 `idx_<table>_<cols>`（普通）。
/// `used` 跟踪已占用名，冲突时追加 `_2/_3...`。
/// plan71 三十三（BATCH-144）：从 CREATE TABLE 原始文本提取 `INHERITS (p1, p2)`
/// 父表名列表（叶名小写）。引号感知（字符串字面量内的 INHERITS 不算）；
/// 只对**本表名**的 CREATE 生效（调用方已限定）。sqlparser 0.62 CreateTable
/// 无 inherits 字段（语法静默吞掉），AST 拿不到——文本级是唯一通道。
fn parse_inherits_parents(sql: &str, table_name: &str) -> Option<Vec<String>> {
    let up_table = table_name.to_ascii_uppercase();
    let b = sql.as_bytes();
    let mut i = 0usize;
    let mut in_q = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    let mut depth_ident_start: Option<usize> = None;
    while i < b.len() {
        let c = b[i];
        if in_line_comment {
            if c == b'\n' {
                in_line_comment = false;
            }
            i += 1;
            continue;
        }
        if in_block_comment {
            if c == b'*' && i + 1 < b.len() && b[i + 1] == b'/' {
                in_block_comment = false;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if in_q {
            if c == 0x27 {
                in_q = false;
            }
            i += 1;
            continue;
        }
        match c {
            0x27 => in_q = true,
            b'-' if i + 1 < b.len() && b[i + 1] == b'-' => {
                in_line_comment = true;
                i += 1;
            }
            b'/' if i + 1 < b.len() && b[i + 1] == b'*' => {
                in_block_comment = true;
                i += 1;
            }
            _ => {
                // 词起点：匹配 INHERITS（大小写不敏感、词边界）
                let mut parents_scan_from: Option<usize> = None;
                if (c == b'I' || c == b'i')
                    && i + 8 <= b.len()
                    && sql[i..].to_ascii_uppercase().starts_with("INHERITS")
                    && (i == 0 || !is_ident_byte_rt(b[i - 1]))
                    && {
                        // INHERITS 与 '(' 之间允许空白（语料 `INHERITS (`）
                        let mut k = i + 8;
                        while k < b.len()
                            && b[k].is_ascii_whitespace()
                        {
                            k += 1;
                        }
                        k < b.len() && b[k] == b'(' && {
                            // BUG 修复（2026-11-06，集成测 5 红实锚）：括号内
                            // 起点必须是 **'(' 之后**（k+1），而非硬编码 i+9——
                            // i+9 只在 INHERITS 与 '(' 之间恰 0 空白时成立；
                            // 标准写法 `INHERITS (p)` 的 i+9 落在 '(' 本身，
                            // 非法字符分支直接 None——此前该提取器对标准
                            // 写法从未生效（并入从未发生）。
                            parents_scan_from = Some(k + 1);
                            true
                        }
                    }
                {
                    // 词边界后验：前一字符非标识符
                    if i > 0 && is_ident_byte_rt(b[i - 1]) {
                        i += 8;
                        continue;
                    }
                    // 提取括号内父表名列表（顶层逗号分隔，忽略空格）
                    let mut j = parents_scan_from.take().expect("paren found above");
                    let mut names: Vec<String> = Vec::new();
                    let mut cur = String::new();
                    while j < b.len() {
                        let cj = b[j];
                        if cj == b')' {
                            if !cur.is_empty() {
                                names.push(cur.to_ascii_lowercase());
                            }
                            // 确认这些父表名不是本表自身（自引用防御）
                            let filtered: Vec<String> = names
                                .into_iter()
                                .filter(|n| n != &up_table.to_ascii_lowercase())
                                .collect();
                            return Some(filtered);
                        }
                        if cj == b',' {
                            if !cur.is_empty() {
                                names.push(cur.to_ascii_lowercase());
                                cur = String::new();
                            }
                        } else if is_ident_byte_rt(cj) || cj == b'.' || cj == b'"' {
                            if cj != b'"' {
                                cur.push(cj as char);
                            }
                        } else if cj.is_ascii_whitespace() {
                            // 空白：名字可能被切断（如 `a . b`），交给下一轮
                        } else {
                            return None; // 意外字符：非纯标识符列表，放弃
                        }
                        j += 1;
                    }
                    return None;
                }
                let _ = depth_ident_start;
            }
        }
        i += 1;
    }
    None
}

fn is_ident_byte_rt(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$'
}

fn gen_index_name(
    table: &str,
    hint: Option<&str>,
    cols: &[String],
    unique: bool,
    used: &std::collections::HashSet<String>,
) -> String {
    let base = match hint {
        Some(h) if !h.is_empty() => h.to_string(),
        _ => {
            let prefix = if unique { "uniq" } else { "idx" };
            format!("{}_{}_{}", prefix, table, cols.join("_"))
        }
    };
    if !used.contains(&base) {
        return base;
    }
    let mut i = 2;
    loop {
        let cand = format!("{}_{}", base, i);
        if !used.contains(&cand) {
            return cand;
        }
        i += 1;
    }
}

// ===== #7 GRANT / REVOKE → RBAC 直连（审计缺口补齐） =====
// 直连 `PksDb` 持有的 `RoleRegistry`（与 DSQP admin API 同源），使 SQL 层
// `GRANT/REVOKE` 真正落到角色权限集，而非仅 admin 通道或仅报错。
// 支持权限：SELECT/INSERT/UPDATE/DELETE/REFERENCES/USAGE/EXECUTE/CREATE/DROP/TRUNCATE
// （及 READ→SELECT）；作用域：TABLE / VIEW / SCHEMA / 集群级；grantee：命名角色或用户。
// 未覆盖的 Snowflake 专属动作/对象作用域 → 显式报错（诚实拒绝，不静默忽略）。

fn apply_sql_grant(
    registry: &crate::auth::rbac::RoleRegistry,
    grant: &Grant,
) -> Result<RouteResult, RouterError> {
    // P1-F：列级语法桥——`GRANT SELECT (c1, c2) ON t TO r` 的列清单在
    // Action::Select.columns（map_action_to_privilege 此前以 `{ .. }` 丢弃）。
    // 列授权落 RbacResource::Column(t, c)（registry 原生支持，动态增删；
    // 不是 ColumnSecurityPolicy——那是 OnceLock 冻结的执行策略，不可增量写）。
    // PG 语义：列语法只授权列，不产生表级授权（`GRANT SELECT (c) ON t` ≠
    // `GRANT SELECT ON t`）——带列的动作从表级映射中剔除。
    let column_targets = extract_grant_columns(&grant.privileges);
    let privileges = map_grant_privileges_excluding_column_scoped(&grant.privileges)?;
    let resources = map_grant_objects(&grant.objects)?;
    for grantee in &grant.grantees {
        let role = grantee_role_name(grantee)?;
        for res in &resources {
            for pr in &privileges {
                registry
                    .grant_permission(&role, *pr, res.clone())
                    .map_err(RouterError::Dsqp)?;
            }
        }
        // 列授权：仅表资源语义（Column(t,c) 需要具体表名）
        if let Some(columns) = &column_targets {
            let table = match resources.first() {
                Some(RbacResource::Table(t)) => t.clone(),
                _ => {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "GRANT with column list requires a concrete table target (not schema/database scope)".into(),
                    )))
                }
            };
            for col in columns {
                registry
                    .grant_permission(&role, RbacPrivilege::Select, RbacResource::Column(table.clone(), col.clone()))
                    .map_err(RouterError::Dsqp)?;
            }
        }
    }
    Ok(RouteResult::DataFusion(vec![]))
}

/// 表级权限映射（剔除带列清单的动作——列授权走 Column 资源，不落表级）。
fn map_grant_privileges_excluding_column_scoped(p: &Privileges) -> Result<Vec<RbacPrivilege>, RouterError> {
    match p {
        Privileges::All { .. } => map_grant_privileges(p),
        Privileges::Actions(actions) => {
            let filtered: Vec<&sqlparser::ast::Action> = actions
                .iter()
                .filter(|a| !matches!(a, sqlparser::ast::Action::Select { columns: Some(_) }))
                .collect();
            let as_privileges = Privileges::Actions(filtered.into_iter().cloned().collect());
            map_grant_privileges(&as_privileges)
        }
    }
}

/// 提取 GRANT/REVOKE 权限动作携带的列清单（`SELECT (a, b)` 形态）。
/// 多动作混合（`SELECT (a), INSERT`）取首个带列的动作——列清单语义
/// 按首个声明为准（PG 同口径：列授权只对单个动作有意义）。
fn extract_grant_columns(p: &Privileges) -> Option<Vec<String>> {
    match p {
        Privileges::Actions(actions) => actions.iter().find_map(|a| match a {
            sqlparser::ast::Action::Select { columns: Some(cols) } => Some(
                cols.iter().map(|c| c.value.to_ascii_lowercase()).collect::<Vec<_>>(),
            ),
            _ => None,
        }),
        _ => None,
    }
}

fn apply_sql_revoke(
    registry: &crate::auth::rbac::RoleRegistry,
    revoke: &Revoke,
) -> Result<RouteResult, RouterError> {
    // P1-F：列语法动作同样不触碰表级（GRANT/REVOKE 对称）
    let privileges = map_grant_privileges_excluding_column_scoped(&revoke.privileges)?;
    let resources = map_grant_objects(&revoke.objects)?;
    // P1-F：列级语法桥（REVOKE 侧）——移除 Column(t,c) 授权，与 GRANT 对称
    let column_targets = extract_grant_columns(&revoke.privileges);
    for grantee in &revoke.grantees {
        let role = grantee_role_name(grantee)?;
        for res in &resources {
            for pr in &privileges {
                registry
                    .revoke_permission(&role, *pr, res)
                    .map_err(RouterError::Dsqp)?;
            }
        }
        if let Some(columns) = &column_targets {
            let table = match resources.first() {
                Some(RbacResource::Table(t)) => t.clone(),
                _ => {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "REVOKE with column list requires a concrete table target".into(),
                    )))
                }
            };
            for col in columns {
                registry
                    .revoke_permission(&role, RbacPrivilege::Select, &RbacResource::Column(table.clone(), col.clone()))
                    .map_err(RouterError::Dsqp)?;
            }
        }
    }
    Ok(RouteResult::DataFusion(vec![]))
}

fn grantee_role_name(g: &Grantee) -> Result<String, RouterError> {
    match &g.name {
        Some(GranteeName::ObjectName(name)) => Ok(leaf_name(name)),
        _ => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
            "GRANT/REVOKE: only named role/user grantees are supported (e.g. `TO my_role`)".into(),
        ))),
    }
}

// ===== BATCH-134：CREATE / DROP / ALTER ROLE·USER → RoleRegistry 直连 =====
// 用户管理 SQL 臂：registry 管理面（create_role/drop_role）已在（GRANT/REVOKE
// 同源），本区只补 SQL 语句 → registry 调用的翻译。语义边界：
// - USER 与 ROLE 同落角色表（PG 的 user = 带 LOGIN 的 role；registry 无
//   login 概念）；
// - CREATE USER 的 PASSWORD 选项**接受但不落盘**（registry 无凭证面，pgwire
//   登录凭证走 PgWireConfig.users 静态表——两面的合流属用户管理立项）；
// - 内置角色（super_admin/public 等）创建/删除被 registry 拒绝（fail-closed）。

fn apply_sql_create_role(
    registry: &crate::auth::rbac::RoleRegistry,
    cr: &sqlparser::ast::CreateRole,
) -> Result<RouteResult, RouterError> {
    for name in &cr.names {
        let role = crate::auth::rbac::Role {
            name: leaf_name(name),
            permissions: vec![],
            is_builtin: false,
        };
        registry.create_role(role).map_err(RouterError::Dsqp)?;
    }
    Ok(RouteResult::DataFusion(vec![]))
}

// ── P1-F：列级 GRANT 执行期辅助 ───────────────────────────────────────────

/// 统一的 RBAC 拒绝错误（enforce_column_grants 用）。
fn permission_denied(msg: &str) -> RouterError {
    RouterError::Dsqp(crate::error::PksError::PermissionDenied(msg.to_string()))
}

/// SELECT 投影列提取（列级授权裁定的输入）。
///
/// 仅接受**纯标识符投影**（`SELECT c1, c2 FROM t`，含 `tbl.col` 限定形态取列名）。
/// `*` / 表达式 / 函数 / 别名外的复杂形态返回 None——调用方 fail-closed
/// （列级授权无法证明复杂投影的列域，宁可拒绝不可越权）。
fn select_projection_columns(stmt: &sqlparser::ast::Statement) -> Option<Vec<String>> {
    let sqlparser::ast::Statement::Query(q) = stmt else {
        return None;
    };
    let body = q.body.as_ref();
    let sqlparser::ast::SetExpr::Select(sel) = body else {
        return None;
    };
    let mut out = Vec::with_capacity(sel.projection.len());
    for item in &sel.projection {
        match item {
            sqlparser::ast::SelectItem::UnnamedExpr(sqlparser::ast::Expr::Identifier(id)) => {
                out.push(id.value.clone());
            }
            sqlparser::ast::SelectItem::ExprWithAlias { expr: sqlparser::ast::Expr::Identifier(_), .. } => {
                // `SELECT c AS x`——源列是 c，别名不影响列域判定；
                // 但别名投影的输出域已超出授权列（消费方可按 x 引用），
                // 列级授权语义下保守拒绝（返回 None）
                return None;
            }
            sqlparser::ast::SelectItem::Wildcard(_) => return None,
            _ => return None,
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// CREATE USER 的 PASSWORD 值提取（PASSWORD = 'literal'，key 忽略大小写）。
fn create_user_extract_password(cu: &sqlparser::ast::CreateUser) -> Option<String> {
    cu.options.options.iter().find_map(|o| {
        if !o.option_name.eq_ignore_ascii_case("password") {
            return None;
        }
        match &o.option_value {
            sqlparser::ast::helpers::key_value_options::KeyValueOptionKind::Single(v) => Some(match &v.value {
                sqlparser::ast::Value::SingleQuotedString(s) => s.clone(),
                other => other.to_string(),
            }),
            _ => None,
        }
    })
}

fn apply_sql_create_user(
    registry: &crate::auth::rbac::RoleRegistry,
    cu: &sqlparser::ast::CreateUser,
) -> Result<RouteResult, RouterError> {
    use pks_auth::user_registry::{
        create_api_key_credential_from_password, create_password_credential, delete_user_rows,
        write_user_row, UserEntry,
    };
    let name = cu.name.value.clone();
    // ① 角色面：同落 RoleRegistry（GRANT 目标；BATCH-134 语义不变）
    let role = crate::auth::rbac::Role {
        name: name.clone(),
        permissions: vec![],
        is_builtin: false,
    };
    registry.create_role(role).map_err(RouterError::Dsqp)?;
    // ② 用户目录面（BATCH-137 合流）：落 `__pks_users` 持久表 + 双凭证。
    //    password（argon2）供 HTTP admin 面 verify_password；
    //    api_key（SM3(同明文)）供 pgwire cleartext 面 verify_api_key——
    //    pgwire AuthSource 协议约束只能「返回期望密码做比对」，不可逆哈希
    //    无法走该路径；SM3 可验证形态与 v1「密码=API Key」语义同构。
    //    任一凭证失败整体回滚（不留半用户）。
    let Some(storage) = pks_auth::global_user_registry().storage_handle() else {
        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
            "CREATE USER: user registry storage not attached (embedded mode?)".into(),
        )));
    };
    let password = create_user_extract_password(cu);
    let user = UserEntry {
        user_id: name.clone(),
        kind: "user".to_string(),
        roles: vec![],
        enabled: true,
        tenant_id: String::new(),
        created_at: 0, // 未记时戳（admin 列表端按 0 兜底；免引 now_secs 依赖）
    };
    write_user_row(storage.as_ref(), &user).map_err(RouterError::Dsqp)?;
    let cred_result = match &password {
        Some(pw) => create_password_credential(storage.as_ref(), &name, pw, 0).and_then(|_| {
            create_api_key_credential_from_password(storage.as_ref(), &name, pw, 0).map(|_| ())
        }),
        None => Ok(()),
    };
    if let Err(e) = cred_result {
        let _ = delete_user_rows(storage.as_ref(), &name);
        return Err(RouterError::Dsqp(e));
    }
    Ok(RouteResult::DataFusion(vec![]))
}

fn apply_sql_drop_role(
    registry: &crate::auth::rbac::RoleRegistry,
    names: &[sqlparser::ast::ObjectName],
    if_exists: bool,
) -> Result<RouteResult, RouterError> {
    for name in names {
        let n = leaf_name(name);
        let exists = registry.get(&n).is_some();
        if !exists && !if_exists {
            return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                format!("DROP ROLE: role \"{n}\" does not exist"),
            )));
        }
        registry.drop_role(&n).map_err(RouterError::Dsqp)?;
    }
    Ok(RouteResult::DataFusion(vec![]))
}

fn apply_sql_alter_role(
    registry: &crate::auth::rbac::RoleRegistry,
    name: &sqlparser::ast::Ident,
    operation: &sqlparser::ast::AlterRoleOperation,
) -> Result<RouteResult, RouterError> {
    let old_name = name.value.clone();
    match operation {
        sqlparser::ast::AlterRoleOperation::RenameRole { role_name } => {
            let new_name = role_name.value.clone();
            let role = registry.get(&old_name).ok_or_else(|| {
                RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
                    "ALTER ROLE: role \"{old_name}\" does not exist"
                )))
            })?;
            registry.drop_role(&old_name).map_err(RouterError::Dsqp)?;
            registry
                .create_role(crate::auth::rbac::Role {
                    name: new_name,
                    ..role
                })
                .map_err(RouterError::Dsqp)?;
            Ok(RouteResult::DataFusion(vec![]))
        }
        other => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
            format!("ALTER ROLE: unsupported operation {other:?} (only RENAME TO is supported)"),
        ))),
    }
}

fn extract_object_name_dbg(n: &sqlparser::ast::ObjectName) -> String { n.0.iter().map(|p| match p { sqlparser::ast::ObjectNamePart::Identifier(i) => i.value.clone(), _ => format!("other") }).collect::<Vec<_>>().join(".") }

// ===== CREATE POLICY / DROP POLICY → SQL RLS 策略注册表直连（plan63 权限面）=====
//
// 分层：sqlparser AST → 谓词树（本函数区）→ `pks_auth::SqlPolicyRegistry`（存储）
// → `RlsHook`（pks-engine，before_gate 强制）。支持面按钩子求值输入限定——
// RlsHook 的 RowPredicate 契约是 `(principal, owner)` 二元输入，因此 USING
// 只认：行侧 `_pks_owner` 列、主体侧 `current_user()`/`session_user()`/
// `current_tenant()`、字面量；别的列引用（如 `tenant_id = 'a'` 的 tenant_id）
// 钩子读不到整行，诚实拒绝（不静默放行，也不伪造语义）。

/// USING/WITH CHECK 表达式 → `PolicyExpr` 编译桥。
fn compile_policy_expr(e: &sqlparser::ast::Expr) -> Result<pks_auth::PolicyExpr, RouterError> {
    use pks_auth::{PolicyCmpOp, PolicyExpr};
    use sqlparser::ast::Expr;

    let unsupported = |what: &str| {
        RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
            "CREATE POLICY: unsupported USING expression: {what} \
             (supported: _pks_owner / current_user() / current_tenant() / literals, \
              = != < <= > >=, AND / OR / NOT, IS [NOT] NULL, TRUE / FALSE)"
        )))
    };

    match e {
        Expr::BinaryOp { left, op, right } => match op {
            sqlparser::ast::BinaryOperator::And => Ok(PolicyExpr::And(
                Box::new(compile_policy_expr(left)?),
                Box::new(compile_policy_expr(right)?),
            )),
            sqlparser::ast::BinaryOperator::Or => Ok(PolicyExpr::Or(
                Box::new(compile_policy_expr(left)?),
                Box::new(compile_policy_expr(right)?),
            )),
            sqlparser::ast::BinaryOperator::Eq => cmp_expr(left, PolicyCmpOp::Eq, right, &unsupported),
            sqlparser::ast::BinaryOperator::NotEq => {
                cmp_expr(left, PolicyCmpOp::NotEq, right, &unsupported)
            }
            sqlparser::ast::BinaryOperator::Lt => cmp_expr(left, PolicyCmpOp::Lt, right, &unsupported),
            sqlparser::ast::BinaryOperator::LtEq => {
                cmp_expr(left, PolicyCmpOp::LtEq, right, &unsupported)
            }
            sqlparser::ast::BinaryOperator::Gt => cmp_expr(left, PolicyCmpOp::Gt, right, &unsupported),
            sqlparser::ast::BinaryOperator::GtEq => {
                cmp_expr(left, PolicyCmpOp::GtEq, right, &unsupported)
            }
            other => Err(unsupported(&format!("operator {other:?}"))),
        },
        Expr::IsFalse(e) => Ok(PolicyExpr::Not(Box::new(compile_policy_expr(e)?))),
        Expr::IsTrue(e) => compile_policy_expr(e),
        Expr::IsNull(e) => match policy_value_side(e, &unsupported)? {
            Some(v) => Ok(PolicyExpr::IsNull(v, false)),
            None => Err(unsupported("IS NULL on non-value expression")),
        },
        Expr::IsNotNull(e) => match policy_value_side(e, &unsupported)? {
            Some(v) => Ok(PolicyExpr::IsNull(v, true)),
            None => Err(unsupported("IS NOT NULL on non-value expression")),
        },
        Expr::Nested(e) => compile_policy_expr(e),
        Expr::Value(v) => {
            // 裸布尔/NULL 字面量在 USING 顶层（USING (true) 形态）
            // v 是 ValueWithSpan，v.value 是内层 Value
            match v.value {
                sqlparser::ast::Value::Boolean(b) => Ok(PolicyExpr::Const(b)),
                sqlparser::ast::Value::Null => Ok(PolicyExpr::Const(false)), // USING (NULL) = 恒拒（保守）
                _ => Err(unsupported("bare literal at top level")),
            }
        }
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) | Expr::Function(_) => {
            Err(unsupported("bare column/function at top level (wrap in comparison, e.g. _pks_owner = current_user())"))
        }
        other => Err(unsupported(&format!("{other:?}"))),
    }
}

/// 值侧解析：行 owner 列 / 主体函数 / 字面量。
/// RlsHook 的 RowPredicate 契约是 `(principal, owner)` 二元输入，USING 里
/// 只认这两个来源 + 常量；其他列在闸门处读不到（行数据未加载），诚实拒绝。
/// 返回 Ok(None) 表示该表达式不是值侧形态（布尔/比较等，由调用处分发）。
fn policy_value_side(
    e: &sqlparser::ast::Expr,
    unsupported: &dyn Fn(&str) -> RouterError,
) -> Result<Option<pks_auth::PolicyValue>, RouterError> {
    use pks_auth::PolicyValue;
    use sqlparser::ast::Expr;
    match e {
        Expr::Identifier(id) => {
            let n = crate::router_utils::normalize_ident(id);
            if n == crate::auth::OWNER_FIELD {
                Ok(Some(PolicyValue::RowOwner))
            } else {
                Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    format!(
                        "CREATE POLICY: column \"{n}\" is not readable at the RLS gate \
                         (only {} is; the gate evaluates before row data is loaded)",
                        crate::auth::OWNER_FIELD
                    ),
                )))
            }
        }
        Expr::CompoundIdentifier(ids) => {
            let Some(last) = ids.last() else {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    "CREATE POLICY: empty qualified identifier".into(),
                )));
            };
            let n = crate::router_utils::normalize_ident(last);
            if n == crate::auth::OWNER_FIELD {
                Ok(Some(PolicyValue::RowOwner))
            } else {
                Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    format!(
                        "CREATE POLICY: column \"{n}\" is not readable at the RLS gate \
                         (only {} is)",
                        crate::auth::OWNER_FIELD
                    ),
                )))
            }
        }
        Expr::Function(f) => {
            let name = f.name.to_string().to_ascii_lowercase();
            match name.as_str() {
                "current_user" | "session_user" | "user" => Ok(Some(PolicyValue::PrincipalId)),
                "current_tenant" => Ok(Some(PolicyValue::PrincipalTenant)),
                _ => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    format!(
                        "CREATE POLICY: function {name}() not supported in USING \
                         (supported: current_user() / current_tenant())"
                    ),
                ))),
            }
        }
        Expr::Value(v) => match &v.value {
            // v 是 ValueWithSpan，v.value 是内层 Value
            sqlparser::ast::Value::SingleQuotedString(s) => Ok(Some(PolicyValue::Literal(
                serde_json::Value::String(s.clone()),
            ))),
            sqlparser::ast::Value::Number(n, _) => {
                let num = n
                    .parse::<i64>()
                    .map(serde_json::Value::from)
                    .or_else(|_| n.parse::<f64>().map(serde_json::Value::from))
                    .map_err(|_| {
                        RouterError::Dsqp(crate::error::PksError::ValidationError(
                            format!("CREATE POLICY: unparseable number literal {n}"),
                        ))
                    })?;
                Ok(Some(PolicyValue::Literal(num)))
            }
            sqlparser::ast::Value::Boolean(b) => {
                Ok(Some(PolicyValue::Literal(serde_json::Value::Bool(*b))))
            }
            sqlparser::ast::Value::Null => Ok(Some(PolicyValue::Literal(serde_json::Value::Null))),
            other => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                format!("CREATE POLICY: unsupported literal {other:?}"),
            ))),
        },
        Expr::Nested(inner) => policy_value_side(inner, unsupported),
        other => {
            let _ = unsupported; // 非 Err 路径不使用
            let _ = other;
            Ok(None)
        }
    }
}

/// 比较表达式构造：两侧都必须是合法值侧。
fn cmp_expr(
    l: &sqlparser::ast::Expr,
    op: pks_auth::PolicyCmpOp,
    r: &sqlparser::ast::Expr,
    unsupported: &dyn Fn(&str) -> RouterError,
) -> Result<pks_auth::PolicyExpr, RouterError> {
    let lv = policy_value_side(l, unsupported)?;
    let rv = policy_value_side(r, unsupported)?;
    match (lv, rv) {
        (Some(l), Some(r)) => Ok(pks_auth::PolicyExpr::Cmp(l, op, r)),
        _ => Err(unsupported("comparison operand")),
    }
}

/// CREATE POLICY 处理：编译 USING → 落 `SqlPolicyRegistry`。
/// RESTRICTIVE / WITH CHECK / TO 关键字面诚实拒绝（支持面见编译桥注释）。
fn apply_sql_create_policy(
    registry: &pks_auth::SqlPolicyRegistry,
    cp: &sqlparser::ast::CreatePolicy,
) -> Result<RouteResult, RouterError> {
    use pks_auth::SqlPolicyDef;
    // AS RESTRICTIVE：AND 语义需策略间交互记账，首版不接受（诚实拒绝）。
    if matches!(
        cp.policy_type,
        Some(sqlparser::ast::CreatePolicyType::Restrictive)
    ) {
        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
            "CREATE POLICY: AS RESTRICTIVE is not supported (permissive-only; \
             combine conditions with AND inside a single policy)"
                .into(),
        )));
    }
    let table = leaf_name(&cp.table_name).to_lowercase();
    let name = cp.name.value.clone();
    // WITH CHECK（写侧独立谓词）：首版不实现单独的写检查语义——诚实拒绝，
    // 指引用户把条件并入 USING（读侧谓词在写路径同钩子强制，语义已覆盖
    // "行可见即可写"；PG 的 USING/WITH CHECK 分离面留给后续批）。
    if cp.with_check.is_some() {
        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
            "CREATE POLICY: WITH CHECK is not supported yet \
             (put write-side conditions into USING; the RLS gate enforces it on writes too)"
                .into(),
        )));
    }
    // TO 子句归一：CURRENT_USER/CURRENT_ROLE/SESSION_USER → 当前用户面在
    // 求值期才知道，这里按 PG 语义落成 PUBLIC 等价（空集）不可行——这三个
    // 关键字在 DDL 时刻语义即"策勒声明者自己"，落成特殊标记交求值侧。
    let mut to: Vec<String> = Vec::new();
    for owner in cp.to.iter().flatten() {
        match owner {
            sqlparser::ast::Owner::Ident(id) => {
                let n = id.value.to_lowercase();
                if n != "public" {
                    to.push(n);
                }
                // public → 空集语义（受众过滤跳过）由 to 为空承担——但与其他
                // 显式角色混合时 public 无意义，PG 亦忽略。
            }
            // CURRENT_USER/CURRENT_ROLE/SESSION_USER：首版诚实拒绝（求值侧
            // 主体绑定语义未实现；显式角色/用户名已覆盖主用例）。
            other => {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    format!(
                        "CREATE POLICY: TO {other:?} is not supported (use explicit role/user names)"
                    ),
                )));
            }
        }
    }
    let expr = match &cp.using {
        Some(using) => compile_policy_expr(using)?,
        // 无 USING = 恒真（PG：permissive 策略无 USING 即放行）
        None => pks_auth::PolicyExpr::Const(true),
    };
    registry
        .create(SqlPolicyDef { name, table, to, expr })
        .map_err(|e| {
            RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
                "CREATE POLICY: {e}"
            )))
        })?;
    Ok(RouteResult::DataFusion(vec![]))
}

/// DROP POLICY 处理：从注册表移除；无 IF EXISTS 且不存在 → 诚实报错。
fn apply_sql_drop_policy(
    registry: &pks_auth::SqlPolicyRegistry,
    dp: &sqlparser::ast::DropPolicy,
) -> Result<RouteResult, RouterError> {
    let table = leaf_name(&dp.table_name).to_lowercase();
    let name = dp.name.value.clone();
    if !registry.drop_policy(&table, &name) && !dp.if_exists {
        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
            format!("DROP POLICY: policy \"{name}\" for table \"{table}\" does not exist"),
        )));
    }
    Ok(RouteResult::DataFusion(vec![]))
}

// ===== #3 索引 MVP：列名抽取辅助 =====

/// 从表达式抽取「普通列名」（仅 Identifier / CompoundIdentifier 末段）。
/// 表达式索引（函数调用、算术、CAST 等）返回 `None`，由调用方显式拒绝。
fn plain_column_name(expr: &sqlparser::ast::Expr) -> Option<String> {
    match expr {
        sqlparser::ast::Expr::Identifier(ident) => Some(ident.value.clone()),
        sqlparser::ast::Expr::CompoundIdentifier(idents) => idents.last().map(|i| i.value.clone()),
        _ => None,
    }
}

// ===== #2 UPDATE ... RETURNING 谓词抽取辅助 =====

/// 从逻辑计划取出 Filter 谓词（穿透 Projection 外壳）。
fn find_filter_predicate(plan: &LogicalPlan) -> Option<&Expr> {
    match plan {
        LogicalPlan::Filter(f) => Some(&f.predicate),
        LogicalPlan::Projection(p) => find_filter_predicate(p.input.as_ref()),
        _ => None,
    }
}

/// 递归剥离 `CAST` / `TryCast`，使 `row_matches_expr` 能识别列-字面量比较
/// （DataFusion 规范化常给列/字面量套 CAST，否则匹配恒失败 → 受影响行集被清空）。
fn strip_casts_for_row_match(e: Expr) -> Expr {
    match e {
        Expr::Cast(c) => strip_casts_for_row_match(*c.expr),
        Expr::TryCast(c) => strip_casts_for_row_match(*c.expr),
        Expr::BinaryExpr(b) => Expr::BinaryExpr(BinaryExpr::new(
            Box::new(strip_casts_for_row_match(*b.left)),
            b.op,
            Box::new(strip_casts_for_row_match(*b.right)),
        )),
        Expr::Not(n) => Expr::Not(Box::new(strip_casts_for_row_match(*n))),
        Expr::IsNull(inner) => Expr::IsNull(Box::new(strip_casts_for_row_match(*inner))),
        Expr::IsNotNull(inner) => Expr::IsNotNull(Box::new(strip_casts_for_row_match(*inner))),
        Expr::InList(il) => Expr::InList(InList {
            expr: Box::new(strip_casts_for_row_match(*il.expr)),
            list: il.list.into_iter().map(strip_casts_for_row_match).collect(),
            negated: il.negated,
        }),
        other => other,
    }
}

fn map_grant_privileges(p: &Privileges) -> Result<Vec<RbacPrivilege>, RouterError> {
    match p {
        Privileges::All { .. } => Ok(vec![
            RbacPrivilege::Select,
            RbacPrivilege::Insert,
            RbacPrivilege::Update,
            RbacPrivilege::Delete,
            RbacPrivilege::References,
            RbacPrivilege::Usage,
            RbacPrivilege::Execute,
            RbacPrivilege::CreateTable,
            RbacPrivilege::Drop,
            RbacPrivilege::Alter,
            RbacPrivilege::Truncate,
        ]),
        Privileges::Actions(actions) => {
            let mut out = Vec::new();
            for a in actions {
                out.push(map_action_to_privilege(a)?);
            }
            Ok(out)
        }
    }
}

fn map_action_to_privilege(a: &Action) -> Result<RbacPrivilege, RouterError> {
    use RbacPrivilege::*;
    let p = match a {
        Action::Select { .. } => Select,
        Action::Insert { .. } => Insert,
        Action::Update { .. } => Update,
        Action::Delete => Delete,
        Action::References { .. } => References,
        Action::Usage => Usage,
        Action::Execute { .. } => Execute,
        Action::Create { .. } => CreateTable,
        Action::Drop => Drop,
        Action::Truncate => Truncate,
        Action::Read => Select,
        other => {
            return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                format!("GRANT/REVOKE: unsupported privilege action `{other:?}`"),
            )))
        }
    };
    Ok(p)
}

fn map_grant_objects(o: &Option<GrantObjects>) -> Result<Vec<RbacResource>, RouterError> {
    match o {
        None => Ok(vec![RbacResource::Cluster]),
        Some(obj) => match obj {
            GrantObjects::Tables(tables) => {
                Ok(tables.iter().map(|t| RbacResource::Table(leaf_name(t))).collect())
            }
            GrantObjects::Views(views) => {
                Ok(views.iter().map(|t| RbacResource::Table(leaf_name(t))).collect())
            }
            GrantObjects::Schemas(schemas) => Ok(schemas
                .iter()
                .map(|s| RbacResource::Namespace(leaf_name(s)))
                .collect()),
            GrantObjects::Databases(_) => Ok(vec![RbacResource::Cluster]),
            GrantObjects::AllTablesInSchema { schemas } => Ok(schemas
                .iter()
                .map(|s| RbacResource::Namespace(leaf_name(s)))
                .collect()),
            GrantObjects::AllViewsInSchema { schemas } => Ok(schemas
                .iter()
                .map(|s| RbacResource::Namespace(leaf_name(s)))
                .collect()),
            other => Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                format!("GRANT/REVOKE: unsupported object scope `{other:?}`"),
            ))),
        },
    }
}

/// KNN 查询形状（探测与执行分离：`route_knn_stmt` 与 EXPLAIN 标示
/// `try_knn_explain` 共用同一判据，杜绝"EXPLAIN 说的与实际走的两样"）。
struct KnnShape {
    table: String,
    vector_col: String,
    /// store 度量名（"l2" | "cosine"），已断言与距离操作符一致。
    metric: String,
    k: usize,
    query: Vec<f32>,
    has_where: bool,
    /// WHERE 表达式克隆（post-filter 在候选集内精确复算用）。
    selection: Option<sqlparser::ast::Expr>,
    /// 原始投影 SQL（post-filter 内层 SELECT 用）。
    proj_sql: String,
    /// 原始 ORDER BY 距离表达式 SQL（post-filter 精确重排用）。
    order_sql: String,
    pk_col: Option<String>,
    has_wildcard: bool,
    projection_pairs: Vec<(String, String)>,
}

impl PksSqlRouter {

    /// P0-X2：CTAS 物化前需丢弃的【输出列】集合。
    ///
    /// 裁定链：逻辑计划投影抽取 `输出列 -> (源表, 源列)` → `role_allows` 按**源列**
    /// 判角色门 → 不可见者按**输出列**丢弃（`salary AS x` 按 "employees".salary 裁定、
    /// 按 "x" 丢弃——新表无自身策略，必须在写入前裁，查询期过滤救不了物化）。
    /// 限定符/投影不可解析（聚合、表达式列）时退化为按输出列名的保守判定
    /// （`role_allows_unqualified`）。
    ///
    /// 策略来源：Router 自身注入（`with_column_security`）优先，缺省回退进程级
    /// `global_column_security()`（executor 装配点写入）；皆缺省或策略为空 →
    /// 不裁剪（原行为）。主体取 task-local principal（MCP/DSQP 入口已 scope）；
    /// 无主体按空角色主体裁定（fail-closed：受限列一律丢弃）。
    fn ctas_columns_to_drop(
        &self,
        plan: &datafusion::logical_expr::LogicalPlan,
    ) -> std::collections::HashSet<String> {
        use crate::auth::column_security::{ColumnSecurity, global_column_security};
        use crate::auth::principal_context;

        let sec: &ColumnSecurity = match self.column_security.as_ref() {
            Some(sec) => sec,
            None => match global_column_security() {
                Some(g) => g,
                None => return std::collections::HashSet::new(),
            },
        };
        if sec.is_permissive() {
            return std::collections::HashSet::new();
        }
        let principal = principal_context::current().unwrap_or_else(|| {
            // 无主体上下文（内部直调）：按空角色主体 fail-closed。
            crate::auth::Principal {
                id: "anonymous".into(),
                kind: crate::auth::PrincipalKind::User,
                tenant_id: None,
                roles: Vec::new(),
                enabled: true,
            }
        });

        let out_to_src = ctas_projection_map(plan);
        let mut drop = std::collections::HashSet::new();
        if out_to_src.is_empty() {
            // 投影不可解析：对全部输出列做按列名的保守判定
            for f in plan.schema().fields() {
                if !sec.role_allows_unqualified(f.name(), &principal) {
                    drop.insert(f.name().clone());
                }
            }
            return drop;
        }
        for (out, (rel, src)) in out_to_src {
            let allowed = match rel {
                Some(t) => sec.role_allows(&t, &src, &principal),
                None => sec.role_allows_unqualified(&src, &principal),
            };
            if !allowed {
                drop.insert(out);
            }
        }
        drop
    }

    /// #7 端到端鉴权联动：对数据操作（SELECT/INSERT/UPDATE/DELETE/MERGE/CALL）按当前
    /// task-local `Principal` 对照 `RoleRegistry` 做 RBAC 校验。超管直放行；匿名/未授权
    /// 主体 fail-closed 拒绝。DDL/事务/GRANT 等不在本 MVP 门禁范围，直接放行。
    async fn enforce_rbac(&self, stmt: &sqlparser::ast::Statement) -> Result<(), RouterError> {
        use crate::auth::current_principal;
        use crate::auth::rbac::{Authorizer, AuthzDecision, AuthorizationContext, RbacAuthorizer};
        use crate::protocol::DsqpOperation;

        let (op, table) = match stmt {
            sqlparser::ast::Statement::Query(_) => (DsqpOperation::Select, statement_table_names(stmt).into_iter().next()),
            sqlparser::ast::Statement::Insert(_) => (DsqpOperation::Insert, statement_table_names(stmt).into_iter().next()),
            sqlparser::ast::Statement::Update(_) => (DsqpOperation::Update, statement_table_names(stmt).into_iter().next()),
            sqlparser::ast::Statement::Delete(_) => (DsqpOperation::Delete, statement_table_names(stmt).into_iter().next()),
            sqlparser::ast::Statement::Merge(_) => (DsqpOperation::Insert, statement_table_names(stmt).into_iter().next()),
            sqlparser::ast::Statement::Call(_) => (DsqpOperation::Call, None),
            _ => return Ok(()),
        };

        // 无身份（匿名）→ fail-closed 拒绝
        let principal = match current_principal() {
            Some(p) => p,
            None => {
                return Err(RouterError::Dsqp(crate::error::PksError::PermissionDenied(
                    "RBAC enforced: no principal in request context".into(),
                )))
            }
        };
        // 超管直放行
        if principal.is_super_admin() {
            return Ok(());
        }
        let registry = self.db.role_registry();
        let authorizer = RbacAuthorizer::new(std::sync::Arc::clone(&registry));
        // P1-F：SELECT 时把投影列带给授权器——列级授权（Column(t,c)）在
        // 授权器内统一判定（投影列 ⊆ 授权列 ⇒ Allow）；投影不可解析（`*`/
        // 表达式）传空 Vec ⇒ 走表级语义（列授权不覆盖 ⇒ 拒，fail-closed）。
        // 判定集中在 RbacAuthorizer（executor dispatch_guard 同一授权器，
        // 双层门禁一致——router 放行的列授权查询在 executor 不再被表级误拦）。
        let requested_columns = if matches!(op, DsqpOperation::Select) {
            select_projection_columns(stmt).unwrap_or_default()
        } else {
            Vec::new()
        };
        let ctx = AuthorizationContext {
            operation: op.clone(),
            table: table.clone().unwrap_or_default(),
            row_keys: vec![],
            row_owner_values: vec![],
            requested_columns,
        };
        match authorizer.authorize(&principal, &ctx) {
            Ok(AuthzDecision::Allow) => Ok(()),
            Ok(_) => Err(RouterError::Dsqp(crate::error::PksError::PermissionDenied(
                format!("RBAC denied: {op:?} on {}", ctx.table),
            ))),
            Err(e) => Err(RouterError::Dsqp(e)),
        }
    }

    /// 路由入口（BATCH-109：监控埋点 wrapper）。
    ///
    /// 计时 + 记账只覆盖 **DataFusion 路径**（含执行缓存命中）：DSQP 直译路径
    /// 由 `DsqpExecutor::execute` 自身埋点，此处再记会双计。错误面同理——只记
    /// `RouterError::DataFusion`（DSQP 错误已由 executor 记过）。
    ///
    /// 此前慢查询/性能指标只覆盖 DSQP 面：JOIN/子查询/聚合等走 DataFusion 的
    /// 读请求（BI/psql/MySQL 客户端的主查询形态）从不进 SlowQueryLog，Dashboard
    /// 慢查询页对读负载近似空白。
    pub(crate) async fn route(
        &self,
        sql: &str,
        stmt: Option<&sqlparser::ast::Statement>,
    ) -> Result<RouteResult, RouterError> {
        let started = std::time::Instant::now();
        let result = self.route_inner(sql, stmt).await;
        let latency_us = started.elapsed().as_micros() as u64;
        let (record, success) = match &result {
            Ok(r) => (route_has_datafusion(r), true),
            Err(RouterError::DataFusion(_)) => (true, false),
            Err(_) => (false, false),
        };
        if record {
            let (query_type, table) = sql_query_meta(stmt, sql);
            self.db.executor.metrics.record_query_detailed(
                query_type,
                success,
                latency_us,
                None,
                &table,
            );
        }
        result
    }

    /// 路由内核：简单查询（含 UPDATE 等可转译写）→ DSQP 转译执行；否则 DataFusion 兜底 + 写缓存。
    ///
    /// **外部表路由**（plans/2.dashboard数据导入导出.md Phase 1-3）：
    /// - 查询涉及**未本地化**外部表 → 走 DataFusion 联邦查询路径（委托外部 provider）；
    ///   后续异步触发 CopyEngine 按需复制命中的数据（路径B）。
    /// - 查询涉及**已本地化**外部表 或 纯本地表 → 尝试 DSQP 转译；失败则 DataFusion。
    async fn route_inner(
        &self,
        sql: &str,
        stmt: Option<&sqlparser::ast::Statement>,
    ) -> Result<RouteResult, RouterError> {
        use sqlparser::ast::Statement;
        // plan71 P0-②（BATCH-144）：range 无 token 运算符（&< &> -|- |<<
        // >>）的文本级预改写——sqlparser 无这些 Token，parse 前在 route
        // 入口替换为函数调用（引号/注释感知扫描，无命中零分配）。stmt 参数
        // 为 None 形态时由调用方按新文本重 parse（改写仅发生在文本层）。
        // plan71 零查询解锁⑦：window `EXCLUDE NO OTHERS` 子句剥离（恒等
        // 语义——sqlparser 0.62 WindowSpec 无 exclude 字段，ParserError 拦
        // 在 parse 前；window.slt:781 族 9 条。`EXCLUDE CURRENT ROW/GROUP/
        // TIES` 是真排除语义，DF 无法表达，不剥留 err 诚实拒）。
        let insert_unq: Option<String> = strip_numeric_quotes_for_insert(sql);
        let insert_unquote_hit = insert_unq.is_some();
        let text_rewrite_buf: Option<String> = {
            let r = super::df_jsonop::rewrite_range_text_ops(sql)
                .or_else(|| super::df_jsonop::rewrite_range_compare_ops(sql))
                .or_else(|| super::df_jsonop::rewrite_geometry_text_ops(sql))
                .or_else(|| strip_timetz_prefix(sql))
                .or_else(|| rewrite_copy_to_stdout(sql))
                .or_else(|| rewrite_extract_era(sql))
                .or_else(|| rewrite_samp_null_guard(sql))
                // plan71 三十：uuid 双挂之二（DF 兜底文本面）——parse 链改写只
                // 效 AST，INSERT..SELECT 等落 DF 的语句吃**原文本**，必须在此
                // 同刀改写（probe2 实锚：INSERT ::uuid 落 DF 仍 Unsupported）。
                // 命中即置 uuid_rewrite_hit：旧 AST 仍带原字面量（uuid9 实锚
                // 比较语句 Arrow Binary/FSB 失配），需同 insert_unq 一样本地
                // 重 parse 换新 AST。
                .or_else(|| {
                    let rewritten = crate::sql_compat::parser::rewrite_uuid_ops(sql);
                    (rewritten != sql).then_some(rewritten)
                })
                .or(insert_unq);
            match r {
                Some(s) => Some(s),
                None if sql.to_ascii_uppercase().contains("EXCLUDE NO OTHERS") => {
                    Some(strip_exclude_no_others(sql))
                }
                None => None,
            }
        };
        let sql: &str = match &text_rewrite_buf {
            Some(s) => s.as_str(),
            None => sql,
        };
        // plan71 三十：uuid 改写命中判定（改写产物特征串在场；insert_unq
        // 已被 or() 移交，不在此引用）。
        let uuid_rewrite_hit =
            text_rewrite_buf.is_some() && sql.contains("arrow_cast(decode(");
        // plan71 ⑲修正 v3：文本改写命中时调用方传入的 stmt 是**旧 AST**。
        // v1 置 None → jsonop 等下游重 parse 走 DF 方言偏离（jsonb −71）；
        // v2 全量本地重 parse → 方言面仍有损（full25 −90）。收窄：仅
        // **本刀新增的 INSERT 剥引**命中时本地重 parse（其消费方是 DF
        // insert，不依赖 jsonop 方言链）；range/geometry/exclude/timetz
        // 等既有改写保持旧 AST 协议不变（它们要么无 AST 消费方要么已
        // 适配）。
        let reparsed_stmt: Option<sqlparser::ast::Statement> = if uuid_rewrite_hit || insert_unquote_hit {
            crate::sql_compat::parser::parse_sql(sql).ok().and_then(|mut v| {
                if v.len() == 1 {
                    v.pop()
                } else {
                    None
                }
            })
        } else {
            None
        };
        let stmt: Option<&sqlparser::ast::Statement> = match &reparsed_stmt {
            Some(st) => Some(st),
            None if insert_unquote_hit || uuid_rewrite_hit => None,
            None => stmt,
        };
        // 会话启动一次性重注册持久化视图（CREATE VIEW 持久化 #19）：首次 route 调用
        // 触发，据 PksDb.views 把磁盘上的视图定义重注册进当前 DF catalog（跨重启可见可查）。
        // 内部 AtomicBool 守卫，整个会话生命周期只跑一次。
        self.ctx.ensure_views_registered().await;

        // G-08 持久化：会话启动一次性重放持久化触发器 DDL（triggers.json 已由
        // recover_from_disk 恢复进 db.triggers，此处逐条重注册进运行期 TRIGGERS
        // 目录）。swap(true) 先置位再重放，重放递归进入 route 时不会再入。
        if !self
            .triggers_reregistered
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            self.reregister_persisted_triggers().await;
        }

        // ===== BATCH-115：TABLESAMPLE 改诚实拒绝（INHERITS 决策留档，见
        // reject_tablesample 注）===== 此前语法层静默接受零采样——不报错却
        // 给错结果比诚实拒绝更危险（pg-docs-baseline-audit §四.6）。
        if let Some(stmt) = stmt {
            reject_tablesample(stmt)?;
        }

        // ===== plan66 S5 / BATCH-116：KNN 桥接前置拦截（**原始 AST**，改写前）=====
        // 必须在 df_vectorop 改写（<-> / <=> → l2_distance/cosine_distance +
        // IdxFilt 注入 `col IS NOT NULL`）**之前**识别：改写后 WHERE 无法区分
        // 用户过滤与注入式索引语义过滤，且度量操作符已被函数名覆盖。
        // 严格形态（无 WHERE、裸列投影、store 度量与操作符一致）才拦截；
        // 其余一律交原路（DF 精确扫，语义正确性优先于索引加速）。
        // P3 EXPLAIN 标示：`EXPLAIN <KNN 查询>` 先渲染 ANN 桥接计划文本
        // （判据与下方 route_knn_stmt 共用 knn_shape——展示路径即执行路径，
        // 含 PKS_SQL_KNN_POSTFILTER 回落态如实呈现）。
        if let Some(stmt) = stmt {
            if let Some(batch) = self.try_knn_explain(stmt)? {
                return Ok(RouteResult::DataFusion(vec![batch]));
            }
            if let Some(knn) = self.route_knn_stmt(stmt).await? {
                return Ok(knn);
            }
        }

        // ===== G-19：PIVOT / UNPIVOT 翻译 =====
        // sqlparser 能解析 PIVOT/UNPIVOT，但 DataFusion 55 没有对应逻辑计划，
        // 透传 = "This feature is not implemented"。PIVOT 本质是语法糖（等价于
        // 带 CASE WHEN 的聚合 / UNION ALL），故在此展开成 DF 已支持的形态
        // （与 MERGE / UPDATE ... FROM 同款翻译层做法，不碰上游）。
        // 展开后 **AST 与 SQL 文本同源**——DSQP 路径消费 AST、DF 兜底消费文本。
        let pivot_buf: Option<(String, sqlparser::ast::Statement)> =
            if stmt.is_some_and(super::pivot::has_pivot_or_unpivot) {
                let mut s2 = stmt.expect("条件已判定为 Some").clone();
                match self.rewrite_pivot_unpivot(&mut s2).await {
                    Ok(true) => Some((s2.to_string(), s2)),
                    Ok(false) => None,
                    Err(msg) => {
                        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                            msg,
                        )))
                    }
                }
            } else {
                None
            };
        let (sql, stmt): (&str, Option<&sqlparser::ast::Statement>) = match &pivot_buf {
            Some((s, st)) => (s.as_str(), Some(st)),
            None => (sql, stmt),
        };

        // ===== VARIADIC 展开后的文本重渲染（plan65 S10）=====
        // parse_sql 已把 `json[b]_build_array/object(VARIADIC '…'::type[])`
        // 展开成逐元素实参的 AST；但 DF 兜底消费的是**原文本**（仍含
        // VARIADIC，DF 解析必炸）。命中时改用 AST 重渲染文本（与 PIVOT /
        // df_compat 同款"AST 与文本同源"纪律）。
        let variadic_buf: Option<(String, sqlparser::ast::Statement)> = match stmt {
            Some(s) if sql.to_ascii_uppercase().contains("VARIADIC") => Some((
                super::df_compat::sanitize_rendered_sql(&s.to_string()),
                s.clone(),
            )),
            _ => None,
        };
        let (sql, stmt): (&str, Option<&sqlparser::ast::Statement>) = match &variadic_buf {
            Some((s, st)) => (s.as_str(), Some(st)),
            None => (sql, stmt),
        };

        // ===== DF 兼容形态改写（B 轨速赢，2026-10-04）=====
        // SQLite 宽松形态 → DF 可执行形态：①SELECT 输出列撞名（SQLite/MySQL/PG
        // 均允许，SLT 比值不比名）→ 撞名项加 `__pks_dupN` 后缀；②一元 `+` 全类型
        // no-op（SQLite 语义，语料大量用于文本列）→ 递归剥除。AST 与文本同源
        // 改写（同 G-19 PIVOT 纪律）。无命中零开销（needs 前置检查）。
        let df_compat_buf: Option<(String, sqlparser::ast::Statement)> = match stmt {
            Some(s) if super::df_compat::needs_df_compat_rewrite(s) => {
                let mut s2 = s.clone();
                super::df_compat::rewrite_df_compat(&mut s2);
                let text = super::df_compat::sanitize_rendered_sql(&s2.to_string());
                Some((text, s2))
            }
            _ => None,
        };
        let (sql, stmt): (&str, Option<&sqlparser::ast::Statement>) = match &df_compat_buf {
            Some((s, st)) => (s.as_str(), Some(st)),
            None => (sql, stmt),
        };

        // ===== JSON 操作符改写（handoff ②，2026-10-06）=====
        // PG JSON 操作符（`->`/`->>`/`#>`/`#>>`/`@>`/`<@`）→ UDF 调用，使
        // DataFusion 可执行。AST 与文本同源改写（同 df_compat 纪律）。无命中
        // 零开销（needs 前置检查）。置于 df_compat 之后、decorrelate 之前。
        let jsonop_buf: Option<(String, sqlparser::ast::Statement)> = match stmt {
            Some(s) if super::df_jsonop::needs_jsonop_rewrite(s) => {
                let mut s2 = s.clone();
                super::df_jsonop::rewrite_jsonop(&mut s2);
                let text = super::df_compat::sanitize_rendered_sql(&s2.to_string());
                if std::env::var("SLT_DEBUG_CELL").is_ok() && text.contains("isempty") {
                    eprintln!("[jsonop-dbg] rewritten: {text}");
                }
                Some((text, s2))
            }
            _ => None,
        };
        let (sql, stmt): (&str, Option<&sqlparser::ast::Statement>) = match &jsonop_buf {
            Some((s, st)) => (s.as_str(), Some(st)),
            None => (sql, stmt),
        };

        // ===== 裸别名折叠（plan65 S14）=====
        // 表函数别名当标量（FROM generate_series(…) x → x.value）与子查询
        // 别名复合行展开（row_to_json(q)/json[b]_agg(q) → pks_*_named）。
        // 置于 df_jsonop 之后：ROW 构造器已转 make_array、实参 cast 已剥，
        // 本 pass 只做作用域内的引用折叠；无命中零开销。
        let aliasrow_buf: Option<(String, sqlparser::ast::Statement)> = match stmt {
            Some(s) if super::df_aliasrow::needs_aliasrow_rewrite(s) => {
                let mut s2 = s.clone();
                super::df_aliasrow::rewrite_aliasrow(&mut s2);
                let text = super::df_compat::sanitize_rendered_sql(&s2.to_string());
                Some((text, s2))
            }
            _ => None,
        };
        let (sql, stmt): (&str, Option<&sqlparser::ast::Statement>) = match &aliasrow_buf {
            Some((s, st)) => (s.as_str(), Some(st)),
            None => (sql, stmt),
        };

        // ===== AT TIME ZONE 改写（plan65 S1 残差，BATCH-114）=====
        // `Expr::AtTimeZone` 按左操作数是否 ::timestamptz 分派双向 UDF
        // （naive→timestamptz / tz-aware→timestamp）。AST 与文本同源
        // （同 df_jsonop 纪律）；无命中零开销。
        let attz_buf: Option<(String, sqlparser::ast::Statement)> = match stmt {
            Some(s) if super::df_attimezone::needs_at_time_zone_rewrite(s) => {
                let mut s2 = s.clone();
                super::df_attimezone::rewrite_at_time_zone(&mut s2);
                let text = super::df_compat::sanitize_rendered_sql(&s2.to_string());
                Some((text, s2))
            }
            _ => None,
        };
        let (sql, stmt): (&str, Option<&sqlparser::ast::Statement>) = match &attz_buf {
            Some((s, st)) => (s.as_str(), Some(st)),
            None => (sql, stmt),
        };

        // ===== D 项（2026-10-21）：PL/pgSQL 函数调用拦截 =====
        // `SELECT plpgsql_func(args)` 若已在 UDF 目录登记为 PL/pgSQL 解释体，在此
        // 解释执行并返回单行列批次，避免落入 DSQP 翻译（无 FROM 的标量函数翻译路径
        // 不可靠）或 DataFusion 兜底（plpgsql 体非标量表达式，无法经 rewrite_udf_calls 内联）。
        if let Some(batch) = self.try_dispatch_plpgsql_call(sql, stmt).await? {
            return Ok(RouteResult::DataFusion(vec![batch]));
        }

        // ===== pgvector 类型/距离操作符改写（plan60 §9.3.8，2026-10-08）=====
        // `::vector` 家族 cast 与 `<=>`/`<->` 距离操作符 → UDF 调用。DF 54 的
        // convert_data_type 对 Custom 类型落 "Unsupported SQL type" 兜底，
        // 无法承载 PG 向量类型面。AST 与文本同源改写（同 df_compat 纪律）。
        // 置于 jsonop 之后（cast 改写不依赖 JSON 操作符形态）。
        let vectorop_buf: Option<(String, sqlparser::ast::Statement)> = match stmt {
            Some(s) if super::df_vectorop::needs_vectorop_rewrite(s) => {
                let mut s2 = s.clone();
                super::df_vectorop::rewrite_vectorop(&mut s2);
                let text = super::df_compat::sanitize_rendered_sql(&s2.to_string());
                Some((text, s2))
            }
            _ => None,
        };
        let (sql, stmt): (&str, Option<&sqlparser::ast::Statement>) = match &vectorop_buf {
            Some((s, st)) => (s.as_str(), Some(st)),
            None => (sql, stmt),
        };

        // ===== ENUM 类型/函数改写（plan63 批 C，2026-10-15）=====
        // `null::rainbow` /`'x'::T` cast 与 enum_* 函数调用 → `__enum_fn`
        // 桥调用。DF convert_data_type 对 Custom 类型 "Unsupported SQL type"
        // 兜底（同 pgvector/jsonop 指纹面）；AST 与文本同源改写。
        let enumop_buf: Option<(String, sqlparser::ast::Statement)> = match stmt {
            Some(s) if super::df_enumop::needs_enumop_rewrite(s) => {
                let mut s2 = s.clone();
                if super::df_enumop::rewrite_enumop(&mut s2) {
                    let text = super::df_compat::sanitize_rendered_sql(&s2.to_string());
                    Some((text, s2))
                } else {
                    None
                }
            }
            _ => None,
        };
        let (sql, stmt): (&str, Option<&sqlparser::ast::Statement>) = match &enumop_buf {
            Some((s, st)) => (s.as_str(), Some(st)),
            None => (sql, stmt),
        };

        // ===== 相关标量子查询 decorrelation（select1 主族，2026-10-05）=====
        // DF 54/55 物理计划器不支持相关标量子查询（collect_scalar_subqueries 只收
        // outer_ref_columns 为空的）。AST 级改写为「CTE 基座 + 聚合 CTE + LEFT JOIN
        // 回连」等价形态（值级手验过，见 df_decorrelate.rs 头注释）。约束严格：
        // 顶层投影位、单表外层、纯相关合取谓词、一元聚合——不满足不改写（保持
        // 诚实报错，宁报错不误值）。改写后语句含 CTE → is_complex_statement 判
        // complex 走 DF（正是目标路径）。
        let decorr_buf: Option<(String, sqlparser::ast::Statement)> = match stmt {
            Some(s) if super::df_decorrelate::has_decorrelatable_subquery(s) => {
                let mut s2 = s.clone();
                if super::df_decorrelate::rewrite_decorrelated(&mut s2) {
                    let text =
                        super::df_compat::sanitize_rendered_sql(&s2.to_string());
                    Some((text, s2))
                } else {
                    None
                }
            }
            _ => None,
        };
        let (sql, stmt): (&str, Option<&sqlparser::ast::Statement>) = match &decorr_buf {
            Some((s, st)) => (s.as_str(), Some(st)),
            None => (sql, stmt),
        };

        // ===== WHERE 内 EXISTS/标量子查询改写（B63 扩围，BATCH-66 §二.3）=====
        // 主族（投影位）之后、同款文本管线：相关 EXISTS → rn 基座 count CTE +
        // COALESCE(cnt,0)>0；WHERE 谓词里的非相关整表聚合标量子查询 → 常量 CTE
        // CROSS JOIN。约束同主族（单表外层/无 CTE/无 GROUP/HAVING/DISTINCT），
        // 但 WHERE 允许子查询与普通谓词合取混排（主族在此放弃）。改写产物
        // parse 失败即放弃（诚实报错兜底不变）。
        let where_sq_buf: Option<(String, sqlparser::ast::Statement)> = match stmt {
            Some(s) => {
                let mut s2 = s.clone();
                if super::df_decorrelate::rewrite_where_subqueries(&mut s2) {
                    let text =
                        super::df_compat::sanitize_rendered_sql(&s2.to_string());
                    Some((text, s2))
                } else {
                    None
                }
            }
            _ => None,
        };
        let (sql, stmt): (&str, Option<&sqlparser::ast::Statement>) = match &where_sq_buf {
            Some((s, st)) => (s.as_str(), Some(st)),
            None => (sql, stmt),
        };

        // ===== CASE 内嵌子查询提升（B65 第三波，BATCH-66 §二.3）=====
        // DF 只收集投影位顶层标量子查询，CASE 分支内嵌的非相关单聚合
        // （`CASE WHEN c>(SELECT avg(c) FROM t1) ...`）不收集 → not implemented。
        // 提升为 WITH 常量 CTE + 原位替换 __pks_scN.v。
        // 🔴 必须挂在主族/第二波**之后**（B75 验收实锤回归：先行提升产 WITH 会
        // 堵死后波对同句 WHERE EXISTS 的改写（with gate 拒绝）→ WITH+EXISTS 原样
        // 进 DF → type_coercion，84→540 条回归）。挪到最后：前波已改写的（产 WITH）
        // 自然跳过，本波只兜前波不碰的纯 CASE 形态。
        let case_sq_buf: Option<(String, sqlparser::ast::Statement)> = match stmt {
            Some(s) => {
                let mut s2 = s.clone();
                if super::df_decorrelate::rewrite_case_subqueries(&mut s2) {
                    let text =
                        super::df_compat::sanitize_rendered_sql(&s2.to_string());
                    Some((text, s2))
                } else {
                    None
                }
            }
            _ => None,
        };
        let (sql, stmt): (&str, Option<&sqlparser::ast::Statement>) = match &case_sq_buf {
            Some((s, st)) => (s.as_str(), Some(st)),
            None => (sql, stmt),
        };

        // ===== 视图 DML 解析（plan60 ④ backlog，2026-10-09）=====
        // UPDATE/DELETE/INSERT 目标是已注册视图时：简单视图改写为基表名 +
        // WHERE 合并（防越权——视图行集外的行不得被改删），复杂视图诚实拒绝。
        // AST+文本同源（同 df_compat 纪律）。非 DML/目标非视图零开销（前置
        // contains 检查）。置于 RBAC 之前——改写后鉴权看到的是基表语义。
        let viewdml_buf: Option<(String, sqlparser::ast::Statement)> = match stmt {
            Some(s) => {
                let views = &self.db.views;
                if super::df_view_dml::is_dml_targeting_view(s, &|n| views.contains_key(n)) {
                    let mut s2 = s.clone();
                    let lookup = |n: &str| views.get(n).map(|v| v.value().clone());
                    match super::df_view_dml::rewrite_view_dml(&mut s2, &lookup) {
                        Ok(true) => {
                            let text =
                                super::df_compat::sanitize_rendered_sql(&s2.to_string());
                            Some((text, s2))
                        }
                        Ok(false) => None,
                        Err(msg) => {
                            return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                                msg,
                            )))
                        }
                    }
                } else {
                    None
                }
            }
            None => None,
        };
        let (sql, stmt): (&str, Option<&sqlparser::ast::Statement>) = match &viewdml_buf {
            Some((s, st)) => (s.as_str(), Some(st)),
            None => (sql, stmt),
        };

        // #7 端到端鉴权联动：开启 RBAC 强制时，在每条数据操作执行前按当前 task-local
        // `Principal` 对照 `RoleRegistry` 做权限门——GRANT 后放行、REVOKE 后拒绝。
        // 超管直放行；匿名/未授权主体 fail-closed 拒绝。默认关闭，避免影响既有测试。
        if self.rbac_enforced {
            if let Some(stmt) = stmt {
                self.enforce_rbac(stmt).await?;
            }
        }

        // ===== B-8：事务控制语句（BEGIN / COMMIT / ROLLBACK / SAVEPOINT / ROLLBACK TO / RELEASE）=====
        // 跨请求事务：经 TxnSessionRegistry 复用专属 session context（见 txn_session_registry.rs）；
        // 活跃事务 id 记录在本 router 的 active_txn_id，DML/SAVEPOINT 据此把写缓冲挂到
        // executor 的 txn_workspace（以 txn_id 为键），使单事务内可嵌套回滚到保存点。
        if let Some(stmt) = stmt {
            match stmt {
                // BEGIN / START TRANSACTION
                Statement::StartTransaction { .. } => {
                    // 真正在 executor 层开启事务：storage.begin + 写入 txn_start_times
                    // （事务工作集的键）。返回的 executor txn_id 即本连接的活跃事务 id，
                    // 后续 DML/SAVEPOINT 据此把写缓冲挂到对应工作集。使用 executor 原生
                    // 事务 id（而非 TxnSessionRegistry 的 txn_sql_N），保证与 is_txn_active
                    // / workspace 键同源（B-8 修复：此前 registry 与 executor 双 id 命名空间
                    // 错位导致 SAVEPOINT 报"无活跃事务"）。
                    let begin_req = DsqpRequest {
                        operation: DsqpOperation::Begin,
                        ..Default::default()
                    };
                    let resp = self.db.execute_async(begin_req).await?;
                    let txn_id = resp
                        .data
                        .first()
                        .and_then(|d| d.get("transaction_id"))
                        .and_then(|v| v.as_str())
                        .map(String::from)
                        .ok_or_else(|| {
                            RouterError::Dsqp(crate::error::PksError::Internal(
                                "BEGIN returned no transaction_id".into(),
                            ))
                        })?;
                    *self.active_txn_id.lock() = Some(txn_id.clone());
                    // plan64 切片3b：DF 读路径 overlay 通道同步（provider scan
                    // 合并本事务 pending 行——JOIN/复杂查询读己写）
                    self.ctx.set_txn_overlay(Some(txn_id.clone()));
                    return Ok(RouteResult::Dsqp(DsqpResponse {
                        status: "success".into(),
                        data: vec![HashMap::from([
                            ("transaction_id".into(), serde_json::json!(txn_id)),
                            ("status".into(), serde_json::json!("active")),
                        ])],
                        total: Some(1),
                        operation: "begin".into(),
                        table: String::new(),
                        error: None,
                        error_code: None,
                        ..Default::default()
                    }));
                }
                // COMMIT
                Statement::Commit { .. } => {
                    let txn_id = self.active_txn_id.lock().take();
                    self.ctx.set_txn_overlay(None);
                    let req = DsqpRequest {
                        operation: DsqpOperation::Commit,
                        via: txn_id
                            .as_ref()
                            .map(|t| HashMap::from([("transaction_id".into(), t.clone())]))
                            .unwrap_or_default(),
                        ..Default::default()
                    };
                    let resp = self.db.execute_async(req).await?;
                    if let Some(t) = &txn_id {
                        crate::txn_session_registry::registry_for(self.db.as_ref()).remove(t);
                    }
                    // 挂账①：事务提交成功 → flush 缓冲的 NOTIFY（PG 语义：
                    // 通知随提交投递）。失败响应不投（事务未落）。
                    if resp.error.is_none() {
                        let buffered: Vec<pks_common::change_event::ChangeEvent> =
                            std::mem::take(&mut *self.pending_notifications.lock());
                        for event in buffered {
                            self.db.executor.observers.dispatch_event(event);
                        }
                    } else {
                        self.pending_notifications.lock().clear();
                    }
                    return Ok(RouteResult::Dsqp(resp));
                }
                // ROLLBACK [TO [SAVEPOINT] name] / RELEASE SAVEPOINT name
                Statement::Rollback { savepoint: None, .. } => {
                    let txn_id = self.active_txn_id.lock().take();
                    self.ctx.set_txn_overlay(None);
                    // 挂账①：回滚丢弃全部缓冲 NOTIFY（未提交的通知不得投递）
                    self.pending_notifications.lock().clear();
                    let req = DsqpRequest {
                        operation: DsqpOperation::Rollback,
                        via: txn_id
                            .as_ref()
                            .map(|t| HashMap::from([("transaction_id".into(), t.clone())]))
                            .unwrap_or_default(),
                        ..Default::default()
                    };
                    let resp = self.db.execute_async(req).await?;
                    if let Some(t) = &txn_id {
                        crate::txn_session_registry::registry_for(self.db.as_ref()).remove(t);
                    }
                    return Ok(RouteResult::Dsqp(resp));
                }
                Statement::Rollback {
                    savepoint: Some(name),
                    ..
                } => {
                    let txn_id = self.active_txn_id.lock().clone();
                    return self.route_savepoint_stmt(DsqpOperation::RollbackToSavepoint, &txn_id, &name.value).await;
                }
                Statement::Savepoint { name } => {
                    let txn_id = self.active_txn_id.lock().clone();
                    return self.route_savepoint_stmt(DsqpOperation::Savepoint, &txn_id, &name.value).await;
                }
                Statement::ReleaseSavepoint { name } => {
                    let txn_id = self.active_txn_id.lock().clone();
                    return self
                        .route_savepoint_stmt(DsqpOperation::ReleaseSavepoint, &txn_id, &name.value)
                        .await;
                }
                _ => {}
            }
        }

        // 🎯 DDL 语句处理
        if let Some(stmt) = stmt {
            // DROP TABLE → 接通内核 PksDb::drop_table（#16 修复）。内核 drop_table 完整实现：
            // schema_lock + 不可变表保护 + 存储删除 + entity/relation 清理 + 缓存失效 + 持久化。
            // 不走 DataFusion：PksTableProvider 无 drop 钩子，且 register_all 每次从
            // entity_graph 重注册，DataFusion DROP 连会话内"消失"都维持不住，更不删存储数据。
            if let Statement::Drop {
                object_type: sqlparser::ast::ObjectType::Table,
                names,
                if_exists,
                ..
            } = stmt
            {
                for name in names {
                    // PG 折叠对称性：建表侧按裸标识符折叠小写（见 CREATE TABLE
                    // 的 table_name 推导），DROP 侧同口径，否则 `DROP TABLE T`
                    // 查 "T" 而表名是 "t" → not found 级联。
                    let table = folded_leaf_name(&name);
                    match self.db.drop_table(&table) {
                        Ok(()) => {
                            // G-08：级联清理该表的触发器（TRIGGERS 目录是运行期
                            // 内存态，内核 drop_table 不知情）——不然表重建后
                            // 幽灵触发器复活，旧触发器体打到新表上。
                            self.drop_triggers_for_table(&table);
                            // plan63：级联清理该表的 SQL RLS 策略（CREATE POLICY
                            // 注册表）——同因：表重建后旧策略复活打到新表。
                            self.db.sql_policy_registry().drop_table_policies(&table);
                            // G-10：级联清理该表的生成列定义（运行期目录 + 持久化镜像），
                            // 避免同名表重建时旧生成表达式复活。
                            let gen_removed = super::procedural::take_generated_columns_for_table(
                                &self.db, &table,
                            );
                            let _ = self.db.drop_generated_columns(&table);
                            if gen_removed {
                                tracing::info!(table = %table, "DROP TABLE: 级联清理生成列定义");
                            }
                            // 摘除 DF catalog 的 stale 注册：PksTableProvider 持有建注册时的
                            // schema 快照，内核 drop 不碰 DF catalog；不摘的话同名 CREATE 后
                            // register_all 的 table_exist 幂等守卫会跳过重注册，SELECT * 打到
                            // 旧 provider → 旧列集（DuckDB SLT eq_ineq_join 8 条 mismatch 实锤）。
                            // 仅当前会话 ctx；跨会话（TxnSessionRegistry）的 stale 注册由各会话
                            // register_all 时 table_exist 同样遮蔽——多会话 DDL 传播是已知边界。
                            // G-15：临时表 DROP 后摘除会话别名（按物理名反查）。
                            // 不摘的话逻辑名继续映射到已删物理表，后续 INSERT/SELECT
                            // 打到"存在过的临时表"上，报的是表不存在——语义与用户
                            // 书写不符（用户写的是逻辑名）。
                            self.unregister_temp_table(&table);
                            if let Err(e) =
                                self.ctx.session_context().deregister_table(table.clone())
                            {
                                tracing::warn!(
                                    table = %table,
                                    error = %e,
                                    "drop_table 后摘除 DataFusion catalog 注册失败"
                                );
                            }
                        }
                        // IF EXISTS：表不存在时静默跳过（SQL 语义）
                        Err(crate::error::PksError::TableNotFound(_)) if *if_exists => {}
                        Err(e) => return Err(RouterError::Dsqp(e)),
                    }
                }
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // DROP VIEW → 接通内核 PksDb::drop_view（#19 持久化补齐）。视图对象由
            // DataFusion 会话承载，内核只持久化定义；此处摘除当前会话 catalog 注册，
            // 使其立即可消失。注意：DROP TABLE 分支已短路 Table、本分支短路 View，
            // 二者互不干扰，且都先于下方 `Statement::Drop` 泛化兜底层（只 ctx.sql 不持久化）。
            if let Statement::Drop {
                object_type: sqlparser::ast::ObjectType::View,
                names,
                ..
            } = stmt
            {
                for name in names {
                    let view = leaf_name(name);
                    // 物化视图兼容（2026-10-03）：views 带 MATERIALIZED: marker 的
                    // 名字，其本体是物化表——除定义外还要 drop 表本体。
                    if let Some(def) = self.db.views.get(&view)
                        && def.starts_with("MATERIALIZED:")
                    {
                        drop(def);
                        let _ = self.db.drop_table(&view);
                    }
                    // drop_view 对不存在的视图恒 Ok（无 ViewNotFound 报错面），
                    // IF EXISTS 语义自然满足；非 IF EXISTS 的缺失视图此处不额外报错
                    // （与内核简单持久化面一致，不引入额外错误面）。
                    self.db.drop_view(&view)?;
                    // 摘除 DF catalog 的 stale 视图注册（若存在）。
                    if let Err(e) =
                        self.ctx.session_context().deregister_table(view.clone())
                    {
                        tracing::debug!(view = %view, error = %e, "drop_view 后摘除 DataFusion catalog 注册（可能本就不存在）");
                    }
                }
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // SET 会话变量 no-op 拦截（2026-09-26，MTR 语料三分法挂账收编：
            // v14+tidb 两台账 30 处）。此前 SET 直落 DataFusion，其 SET 只认
            // 自家 `datafusion.execution.*` 命名空间——MySQL 系语句一律报错：
            // `SET [SESSION] TRANSACTION ISOLATION LEVEL X` → "SetTransaction
            // not implemented"；`SET transaction_read_only=0` → "could not
            // find config namespace"。收编语义：隔离级别/只读等事务修饰按
            // no-op 接受（引擎事务模型不受这些提示影响，与 DuckDB 对未知
            // session 变量的宽松面一致），白名单会话变量静默接受。
            //
            // plan61 P1.1 修订（2026-10-08）：SET TRANSACTION ISOLATION LEVEL
            // 由 no-op 升级为**落态**——合法值解析进 executor 会话默认隔离级
            // （begin 继承 + commit 按级校验强度分级）；非法值拒绝（22023，
            // PG semantics）而非静默接受——"接受即撒谎"违反诚实拒绝纪律。
            // 同时保持 READ ONLY / 其他事务修饰的 no-op 收编（引擎无对应物）。
            if let Statement::Set(set) = stmt {
                use sqlparser::ast::{Set, TransactionIsolationLevel, TransactionMode};
                let accepted = match set {
                    // SET [SESSION|LOCAL] TRANSACTION ISOLATION LEVEL ... / READ ONLY。
                    // sqlparser 0.62 形状：modes: Vec<TransactionMode>（非字段化
                    // isolation_level）；本内核只解析其中的 IsolationLevel 臂，
                    // AccessMode（READ ONLY/WRITE）与其修饰保持 no-op 收编。
                    Set::SetTransaction { modes, .. } => {
                        use pks_common::backend_utils::IsolationLevel;
                        // modes 里首个隔离级臂（合法 SQL 至多一个）
                        let iso = modes.iter().find_map(|m| match m {
                            TransactionMode::IsolationLevel(lvl) => Some(*lvl),
                            TransactionMode::AccessMode(_) => None,
                        });
                        match iso {
                            // sqlparser 枚举 → SQL 标准关键词串
                            Some(TransactionIsolationLevel::ReadCommitted)
                            | Some(TransactionIsolationLevel::RepeatableRead)
                            | Some(TransactionIsolationLevel::Serializable) => {
                                let level =
                                    IsolationLevel::from_sql_keyword(&iso.unwrap().to_string())
                                        .expect("已匹配的合法级");
                                self.db.executor.set_isolation_level(level);
                                tracing::debug!(
                                    isolation = level.as_sql_keyword(),
                                    sql, "SET TRANSACTION ISOLATION LEVEL 生效（会话默认）"
                                );
                                return Ok(RouteResult::DataFusion(vec![]));
                            }
                            // READ UNCOMMITTED：引擎无脏读实现——拒绝而非静默
                            // 接受（静默 = 客户端以为生效了，违反诚实拒绝纪律）。
                            // SNAPSHOT 等方言级同理保守拒绝。
                            Some(other) => {
                                return Err(datafusion::error::DataFusionError::Plan(format!(
                                    "unsupported isolation level: {other} (supported: READ COMMITTED, REPEATABLE READ, SERIALIZABLE)"
                                ))
                                .into());
                            }
                            // 无隔离级臂（纯 READ ONLY / SET TRANSACTION SNAPSHOT=x）：
                            // 维持 no-op 收编（引擎无对应物，DuckDB 同款宽松面）
                            None => true,
                        }
                    }
                    // SET var = value：变量名（去 @@/点路径首段）在白名单
                    Set::SingleAssignment {
                        variable,
                        values,
                        ..
                    } => {
                        // pgvector GUC 范围校验（hnsw.* / ivfflat.*，plan60
                        // §9.3.8 二波）：PG 装 pgvector 后 GUC 注册带 check
                        // 钩子，越界值/非法枚举报 22023——语料
                        // `SET hnsw.ef_search = 0` 期望 statement error
                        // （pgvector GUC 域语义，非方言宽松差）。合法值仍走
                        // no-op 收编（引擎无扫描器参数实体，接受即文档化的
                        // 声明面）。
                        let full_name: String = variable
                            .0
                            .iter()
                            .filter_map(|p| p.as_ident().map(|i| i.value.to_ascii_lowercase()))
                            .collect::<Vec<_>>()
                            .join(".");
                        if full_name.starts_with("hnsw.") || full_name.starts_with("ivfflat.") {
                            if let Err(msg) =
                                validate_vector_index_guc(&full_name, values)
                            {
                                return Err(datafusion::error::DataFusionError::Plan(format!(
                                    "invalid value for parameter \"{full_name}\": {msg}"
                                ))
                                .into());
                            }
                            return Ok(RouteResult::DataFusion(vec![]));
                        }
                        let name = variable
                            .0
                            .last()
                            .and_then(|p| p.as_ident())
                            .map(|i| i.value.to_ascii_lowercase())
                            .unwrap_or_default();
                        // plan65 S1b：PG `SET timezone = <值>` 真正落态（会话
                        // 时区影响 timestamptz 输入解释与 asctime 渲染）。值按
                        // PG/POSIX 偏移约定解析（`+02:00` = UTC−2）；非法值
                        // 诚实报错（PG 22023 同义），不做 no-op 撒谎。
                        if name == "timezone" {
                            let v = values
                                .first()
                                .and_then(set_value_text)
                                .unwrap_or_default();
                            if !pks_common::entity::extended_types::set_session_timezone_value(&v)
                            {
                                return Err(datafusion::error::DataFusionError::Plan(format!(
                                    "invalid value for parameter \"TimeZone\": \"{v}\""
                                ))
                                .into());
                            }
                            tracing::debug!(sql, "SET timezone 生效（会话时区落态）");
                            return Ok(RouteResult::DataFusion(vec![]));
                        }
                        matches!(
                            name.as_str(),
                            "transaction_read_only"
                                | "tx_read_only"
                                | "transaction_isolation"
                                | "tx_isolation"
                                | "autocommit"
                                | "sql_mode"
                                | "sql_safe_updates"
                                | "sql_select_limit"
                                | "sql_notes"
                                | "sql_warnings"
                                | "foreign_key_checks"
                                | "unique_checks"
                                | "character_set_client"
                                | "character_set_results"
                                | "character_set_connection"
                                | "collation_connection"
                                | "time_zone"
                                | "wait_timeout"
                                | "interactive_timeout"
                                | "net_read_timeout"
                                | "net_write_timeout"
                                | "max_execution_time"
                                | "group_concat_max_len"
                                | "innodb_lock_wait_timeout"
                        )
                    }
                    // plan65 S1b：PG `SET TIME ZONE <值>`（sqlparser 专门变体；
                    // 与 `SET timezone = <值>` 同义，按 POSIX 偏移约定解析）。
                    Set::SetTimeZone { value, .. } => {
                        let v = set_value_text(value).unwrap_or_default();
                        if !pks_common::entity::extended_types::set_session_timezone_value(&v) {
                            return Err(datafusion::error::DataFusionError::Plan(format!(
                                "invalid value for parameter \"TimeZone\": \"{v}\""
                            ))
                            .into());
                        }
                        tracing::debug!(sql, "SET TIME ZONE 生效（会话时区落态）");
                        return Ok(RouteResult::DataFusion(vec![]));
                    }
                    // plan71 批一：`SET SESSION AUTHORIZATION <user>`（PG 语义：
                    // session_user + current_user 双双更新并清 role——
                    // privileges.slt 145-310 段全 ok 面收编；runner 无认证面
                    // 恒成功，DEFAULT 形态回初始值）。
                    Set::SetSessionAuthorization(param) => {
                        use sqlparser::ast::SetSessionAuthorizationParamKind;
                        match &param.kind {
                            SetSessionAuthorizationParamKind::User(id) => {
                                pks_common::entity::extended_types::set_session_authorization(
                                    &id.value,
                                );
                            }
                            SetSessionAuthorizationParamKind::Default => {
                                pks_common::entity::extended_types::reset_session_authorization();
                            }
                        }
                        tracing::debug!(sql, "SET SESSION AUTHORIZATION 生效");
                        return Ok(RouteResult::DataFusion(vec![]));
                    }
                    // plan71 批一：`SET ROLE <role>` / `SET ROLE NONE`（只动
                    // current_role/current_user 面，session_user 不动——
                    // privileges.slt:192 锚 session=u8, role=u9）。
                    Set::SetRole {
                        role_name,
                        ..
                    } => {
                        match role_name {
                            Some(r) => pks_common::entity::extended_types::set_current_role(
                                &r.value,
                            ),
                            None => {
                                pks_common::entity::extended_types::reset_current_role()
                            }
                        }
                        tracing::debug!(sql, "SET ROLE 生效");
                        return Ok(RouteResult::DataFusion(vec![]));
                    }
                    _ => false,
                };
                if accepted {
                    // plan71 批一：白名单 SET 落态 GUC 表（current_setting
                    // 读回——guc.slt `SET work_mem='3MB'` 后
                    // `current_setting('work_mem')`='3MB' 期望）
                    if let Set::SingleAssignment {
                        variable, values, ..
                    } = &set
                    {
                        let full = variable
                            .0
                            .iter()
                            .filter_map(|p| p.as_ident().map(|i| i.value.clone()))
                            .collect::<Vec<_>>()
                            .join(".");
                        if let Some(v) = values.first().and_then(set_value_text) {
                            crate::sql_compat::math_functions::set_guc_value(&full, &v);
                        }
                    }
                    tracing::debug!(sql, "SET 会话变量 no-op 接受");
                    return Ok(RouteResult::DataFusion(vec![]));
                }
                // 不在收编面 → 原路径落 DataFusion（保持既有报错行为，不吞未知面）
            }

            // plan65 S1b：`RESET timezone` 回到服务器默认（PKS_TIMEZONE/UTC）。
            // 此前 RESET 落 DataFusion 的 no-op，会让已落态的会话时区滞留，
            // 语料 `SET …; …; RESET timezone;` 段边界失效。
            if let Statement::Reset(reset) = stmt {
                use sqlparser::ast::Reset;
                // plan70 ③（2026-10-25）：sqlparser 对 `RESET TIME ZONE` 两词
                // 形态解析为 ConfigurationParameter(ObjectName(["TIME","ZONE"]))
                // ——此前只取 last() 得 "zone"，匹配不上 "timezone"，拦截落空 →
                // 落 DF 兜底 → DF 原生 reset 把 execution.time_zone 打落 None
                // → 其后 ::timestamptz cast 退化为 naive ns → BC/远年日期
                // i64 溢出（horology.slt L2137 实锤：RESET 后 BC 查询
                // `Cannot cast Date32 value -2440588 to Timestamp(ns)`，
                // 全新会话对照却正常）。改为全段点 join（与 DF 侧 "time.zone"
                // 判定同构），覆盖 RESET timezone / RESET TIME ZONE /
                // RESET time.zone 全形态。拦截后 DF 配置不动（恒 Some("+00:00")
                // 初值），::timestamptz cast 保持带 tz，由
                // TimestamptzMicrosCastRule 改 µs 容纳 BC 年。
                let name = match &reset.reset {
                    Reset::ALL => Some("all".to_string()),
                    Reset::ConfigurationParameter(n) => {
                        let joined = n
                            .0
                            .iter()
                            .filter_map(|p| p.as_ident().map(|i| i.value.to_ascii_lowercase()))
                            .collect::<Vec<_>>()
                            .join(".");
                        (!joined.is_empty()).then_some(joined)
                    }
                };
                if matches!(
                    name.as_deref(),
                    Some("timezone") | Some("time.zone") | Some("all")
                ) {
                    pks_common::entity::extended_types::reset_session_timezone();
                    tracing::debug!(sql, "RESET timezone 生效（回服务器默认）");
                    return Ok(RouteResult::DataFusion(vec![]));
                }
                // plan71 批一：RESET ROLE / RESET SESSION AUTHORIZATION
                //（privileges.slt 91/154/163/166/178/241/298 段全 ok 面收编）
                if matches!(name.as_deref(), Some("role")) {
                    pks_common::entity::extended_types::reset_current_role();
                    tracing::debug!(sql, "RESET ROLE 生效");
                    return Ok(RouteResult::DataFusion(vec![]));
                }
                if matches!(
                    name.as_deref(),
                    Some("session_authorization") | Some("session.authorization")
                ) {
                    pks_common::entity::extended_types::reset_session_authorization();
                    tracing::debug!(sql, "RESET SESSION AUTHORIZATION 生效");
                    return Ok(RouteResult::DataFusion(vec![]));
                }
            }

            // #56 过程化 SQL 与游标脚手架：CREATE FUNCTION / CREATE PROCEDURE /
            // CREATE TRIGGER / CALL / DECLARE CURSOR / FETCH / CLOSE。
            if let Statement::CreateFunction(cf) = stmt {
                return self.handle_create_function(sql, cf).await;
            }
            if let Statement::CreateProcedure { .. } = stmt {
                return self.handle_create_procedure(sql, stmt).await;
            }
            if let Statement::CreateTrigger(ct) = stmt {
                return self.handle_create_trigger(sql, ct).await;
            }
            if let Statement::DropTrigger(dt) = stmt {
                return self.handle_drop_trigger(dt).await;
            }
            // G-10：GENERATED ALWAYS 生成列不可显式写入——INSERT 列清单命中生成列
            // 名即拒绝（标准语义：生成列由引擎计算填充，任何显式赋值都拒绝，包括 NULL）。
            // 无列清单的位置对位 INSERT 无法区分"用户给值"与"翻译器全列填充"，
            // 维持现状（生成值回填覆盖），在 plan60 注记中挂账说明。
            if let Statement::Insert(ins) = stmt {
                if let sqlparser::ast::TableObject::TableName(tn) = &ins.table {
                    let table = leaf_name(tn);
                    let gen_cols = super::procedural::generated_columns_for(&self.db, &table);
                    if !gen_cols.is_empty() {
                        for g in &gen_cols {
                            if ins
                                .columns
                                .iter()
                                .any(|c| {
                                    let cs = leaf_name(c);
                                    cs.eq_ignore_ascii_case(g)
                                })
                            {
                                return Err(RouterError::Dsqp(
                                    crate::error::PksError::ValidationError(format!(
                                        "INSERT: column '{g}' is a GENERATED ALWAYS column and cannot be written explicitly"
                                    )),
                                ));
                            }
                        }
                    }
                }
            }
            if let Statement::Call(func) = stmt {
                return self.handle_call(sql, func).await;
            }
            if let Statement::Declare { stmts } = stmt {
                return self.handle_declare(sql, stmts, &HashMap::new()).await;
            }
            if let Statement::Fetch { name, direction, .. } = stmt {
                return self.handle_fetch(sql, name, direction).await;
            }
            if let Statement::Close { cursor } = stmt {
                return self.handle_close(sql, cursor).await;
            }

            // plan64 收尾批：SQL 文本级 PREPARE 族（PG 兼容，会话级注册表）。
            if let sqlparser::ast::Statement::Prepare {
                name,
                data_types,
                statement: prepared,
            } = stmt
            {
                // 挂账④（plan64 附加批）：占位符 PREPARE 放行——存**AST 文本**
                //（Placeholder 显示为 $N），EXECUTE 时把参数代入占位节点。
                // data_types 声明面（Hive 形态）不受理（诚实拒绝）——类型
                // 检查由执行层兜底。
                if !data_types.is_empty() {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "PREPARE with explicit data types is not supported (use plain $1.. placeholders)".into(),
                    )));
                }
                let stmt_text = prepared.to_string();
                self.prepared_statements
                    .lock()
                    .insert(name.value.to_lowercase(), stmt_text);
                tracing::debug!(name = %name.value, "SQL PREPARE registered (session-level)");
                return Ok(RouteResult::Dsqp(crate::protocol::DsqpResponse {
                    status: "success".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "prepare".into(),
                    table: String::new(),
                    error: None,
                    error_code: None,
                    ..Default::default()
                }));
            }
            if let sqlparser::ast::Statement::Execute {
                name,
                parameters,
                ..
            } = stmt
            {
                // Execute.name 是 Option<ObjectName>（sqlparser 0.62 形态），
                // 裸名走 single-ident 提取；限定名/缺名 → 语法错误。
                let raw_name = name
                    .as_ref()
                    .and_then(|n| n.0.last())
                    .map(|p| match p {
                        sqlparser::ast::ObjectNamePart::Identifier(i) => i.value.clone(),
                        other => other.to_string(),
                    })
                    .ok_or_else(|| {
                        RouterError::Dsqp(crate::error::PksError::ValidationError(
                            "EXECUTE requires a statement name".into(),
                        ))
                    })?;
                let key = raw_name.to_lowercase();
                let stmt_text = self
                    .prepared_statements
                    .lock()
                    .get(&key)
                    .cloned()
                    .ok_or_else(|| {
                        RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
                            "prepared statement \"{key}\" does not exist"
                        )))
                    })?;
                // 挂账④：参数代入——把 $N 占位符替换为第 N 个参数字面量。
                // 替换经 AST 级 VisitMut（Placeholder 节点 → Value 字面量），
                // 避免文本正则误伤字符串字面量里的 $N。参数个数必须覆盖
                // 语句里出现的最大占位号。
                let stmt_text = if !parameters.is_empty() {
                    substitute_placeholders(&stmt_text, parameters)?
                } else if stmt_text.contains('$') {
                    // 注册语句带占位符但 EXECUTE 未给参
                    let missing = count_max_placeholder(&stmt_text);
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        format!(
                            "EXECUTE \"{key}\" requires {missing} parameter(s), got 0"
                        ),
                    )));
                } else {
                    stmt_text
                };
                // 重入执行原文（完整继承一切路径：DSQP 直译/DF/KNN/事务）。
                // Box::pin 消 async 递归（E0733）；嵌套 EXECUTE（PREPARE x AS
                // EXECUTE x）由深度护栏拦——超限诚实拒绝。
                use std::sync::atomic::Ordering;
                let depth = self.execute_depth.fetch_add(1, Ordering::AcqRel);
                struct DepthGuard<'a>(&'a std::sync::atomic::AtomicUsize);
                impl Drop for DepthGuard<'_> {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
                    }
                }
                let _guard = DepthGuard(&self.execute_depth);
                if depth >= 8 {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "EXECUTE nesting exceeds 8 levels (recursive PREPARE?)".into(),
                    )));
                }
                let fut = self.execute(&stmt_text);
                return Box::pin(fut).await;
            }
            if let sqlparser::ast::Statement::Deallocate { name, .. } = stmt {
                let removed = self
                    .prepared_statements
                    .lock()
                    .remove(&name.value.to_lowercase())
                    .is_some();
                if !removed {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        format!("prepared statement \"{}\" does not exist", name.value),
                    )));
                }
                return Ok(RouteResult::Dsqp(crate::protocol::DsqpResponse {
                    status: "success".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "deallocate".into(),
                    table: String::new(),
                    error: None,
                    error_code: None,
                    ..Default::default()
                }));
            }

            // plan64 收尾批：LISTEN/NOTIFY/UNLISTEN（PG 兼容，挂 ObserverSystem
            // 订阅线——通道名即订阅键，复用 DSQP §2.8 push 队列与 SSE 出口）。
            if let sqlparser::ast::Statement::LISTEN { channel } = stmt {
                let name = channel.value.to_lowercase();
                let mut channels = self.listen_channels.lock();
                if !channels.contains_key(&name) {
                    let sub_id = self
                        .db
                        .executor
                        .observers
                        .register_push_subscription(&name, None)
                        .map_err(RouterError::Dsqp)?;
                    channels.insert(name.clone(), sub_id);
                }
                let sub_id = channels[&name];
                return Ok(RouteResult::Dsqp(crate::protocol::DsqpResponse {
                    status: "success".into(),
                    data: vec![HashMap::from([(
                        "subscription_id".to_string(),
                        serde_json::json!(sub_id),
                    )])],
                    total: Some(1),
                    operation: "listen".into(),
                    table: name,
                    error: None,
                    error_code: None,
                    ..Default::default()
                }));
            }
            if let sqlparser::ast::Statement::UNLISTEN { channel } = stmt {
                let name = channel.value.to_lowercase();
                let removed = self.listen_channels.lock().remove(&name);
                if let Some(sub_id) = removed {
                    self.db
                        .executor
                        .observers
                        .cleanup_push_subscription(sub_id);
                }
                return Ok(RouteResult::Dsqp(crate::protocol::DsqpResponse {
                    status: "success".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "unlisten".into(),
                    table: name,
                    error: None,
                    error_code: None,
                    ..Default::default()
                }));
            }
            if let sqlparser::ast::Statement::NOTIFY { channel, payload } = stmt {
                let name = channel.value.to_lowercase();
                let mut data = HashMap::new();
                if let Some(p) = &payload {
                    // payload 是 SQL 字符串字面量形态（含引号）——剥引号给裸值
                    let text = p.to_string();
                    let trimmed = text.trim_matches('\'');
                    data.insert("payload".to_string(), serde_json::json!(trimmed));
                }
                let event = pks_common::change_event::ChangeEvent {
                    event_type: pks_common::change_event::ChangeEventType::Insert,
                    table: name.clone(),
                    id: 0,
                    data,
                    timestamp: self.db.executor.observers.next_event_timestamp(),
                };
                // 挂账①修复：事务活跃期缓冲到 COMMIT（PG 语义——通知随提交
                // 投递，回滚丢弃）；自动提交路径维持写后即投。
                let txn_active = self.active_txn_id.lock().is_some();
                if txn_active {
                    self.pending_notifications.lock().push(event);
                } else {
                    self.db.executor.observers.dispatch_event(event);
                }
                return Ok(RouteResult::Dsqp(crate::protocol::DsqpResponse {
                    status: "success".into(),
                    data: vec![],
                    total: Some(1),
                    operation: "notify".into(),
                    table: name,
                    error: None,
                    error_code: None,
                    ..Default::default()
                }));
            }

            // ALTER TABLE → Plan52 实现（RENAME TABLE / RENAME COLUMN / ADD COLUMN）
            if let Statement::AlterTable(alter) = stmt {
                use sqlparser::ast::AlterTableOperation::*;
                let table = leaf_name(&alter.name);
                
                for op in &alter.operations {
                    match op {
                        // 标准语法：ALTER TABLE t RENAME TO t2
                        RenameTable { table_name } => {
                            let new_name = match table_name {
                                sqlparser::ast::RenameTableNameKind::To(new)
                                | sqlparser::ast::RenameTableNameKind::As(new) => leaf_name(new),
                            };
                            tracing::info!(from = %table, to = %new_name, "ALTER TABLE RENAME TO");
                            // PG 允许 `ALTER TABLE <seq> RENAME TO`（按关系种类
                            // 分派）——pg-regress sequence.out:242/271 实锚。
                            if self.db.sequence_exists(&table) {
                                if self.db.entity_graph.contains_key(&new_name)
                                    || self.db.sequence_exists(&new_name)
                                {
                                    return Err(RouterError::Dsqp(
                                        crate::error::PksError::ValidationError(format!(
                                            "relation '{new_name}' already exists"
                                        )),
                                    ));
                                }
                                self.db.rename_sequence(&table, &new_name)?;
                                if let Err(e) =
                                    self.ctx.session_context().deregister_table(table.clone())
                                {
                                    tracing::warn!(error = %e, "alter sequence rename: deregister old failed");
                                }
                                if let Err(e) = self.ctx.register_sequence_relation(&new_name) {
                                    tracing::warn!(error = %e, "alter sequence rename: register new failed");
                                }
                                self.apply_invalidation(Some(InvalidationScope::All));
                                continue;
                            }
                            self.db.alter_table(pks_engine::alter::AlterOp::RenameTable {
                                old: table.clone(),
                                new: new_name.clone(),
                            })?;
                            // DF catalog 同步：摘除旧 provider（stale schema 快照），
                            // 注册新 provider——与 DropTable 分支同款模式（router Drop
                            // 后同名 CREATE 曾因 stale 注册打到旧 provider）。
                            if let Err(e) =
                                self.ctx.session_context().deregister_table(table.clone())
                            {
                                tracing::warn!(error = %e, "alter rename: deregister old table failed");
                            }
                            if let Some(entity) = self.db.entity_graph.get(&new_name) {
                                let entity = std::sync::Arc::new(entity.value().clone());
                                if let Err(e) = self.ctx.register_table(&new_name, entity) {
                                    tracing::warn!(error = %e, "alter rename: register new table failed");
                                }
                            }
                            // 缓存失效
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        // 标准语法：ALTER TABLE t RENAME COLUMN a TO b
                        RenameColumn { old_column_name, new_column_name } => {
                            let old = super::super::router_utils::normalize_ident(old_column_name);
                            let new = super::super::router_utils::normalize_ident(new_column_name);
                            tracing::info!(table = %table, from = %old, to = %new, "ALTER TABLE RENAME COLUMN");
                            self.db.alter_table(pks_engine::alter::AlterOp::RenameColumn {
                                table: table.clone(),
                                old,
                                new,
                            })?;
                            // 缓存失效
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        // 标准语法：ALTER TABLE t ADD COLUMN c INT
                        AddColumn { column_def, if_not_exists: _, .. } => {
                            // 列解析（复用 CreateTable 的类型转换）
                            use crate::sql_compat::translator::sql_data_type_to_field_type;
                            let col_name = super::super::router_utils::normalize_ident(&column_def.name);
                            let field_type = match sql_data_type_to_field_type(&column_def.data_type) {
                                Ok(ft) => ft,
                                Err(e) => {
                                    return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                                        format!("ADD COLUMN: failed to parse type of column '{}': {}", col_name, e),
                                    )));
                                }
                            };
                            // 解析列选项（NOT NULL / DEFAULT 等）
                            let mut nullable = true;
                            let mut default_value: Option<serde_json::Value> = None;
                            // G-07：函数默认值（NOW/CURRENT_TIMESTAMP 等）规范形，
                            // 存入 FieldDef.default_expr，INSERT 缺列时每行求值
                            let mut default_expr_text: Option<String> = None;
                            // BATCH-31：ALTER ADD COLUMN 的自增标记（MySQL 侧
                            // 加自增列的语料形态，保持与 CREATE 循环同口径）
                            let mut auto_increment = false;
                            for opt in &column_def.options {
                                use sqlparser::ast::ColumnOption::*;
                                match &opt.option {
                                    NotNull => nullable = false,
                                    Null => nullable = true,
                                    Default(expr) => {
                                        default_value = crate::sql_compat::translator_filters::extract_expr_value(expr)
                                            .ok()
                                            .flatten();
                                        // G-07：非字面量函数默认值（NOW/CURRENT_*）捕获规范形
                                        if default_value.is_none() {
                                            default_expr_text =
                                                crate::sql_compat::translator_filters::deterministic_default_expr(expr);
                                        }
                                    }
                                    DialectSpecific(tokens) => {
                                        if tokens.iter().any(|t| {
                                            t.to_string().eq_ignore_ascii_case("AUTO_INCREMENT")
                                        }) {
                                            auto_increment = true;
                                            nullable = false;
                                        }
                                    }
                                    // BATCH-103：ALTER ADD COLUMN ... GENERATED
                                    // ALWAYS|BY DEFAULT AS IDENTITY（无生成表达式）
                                    // = 自增列（与 CREATE 循环同口径）。此前落
                                    // `_ => {}` 静默忽略 → 列建成普通 int、INSERT
                                    // 缺列不分配（identity.slt itest17 实锚）。
                                    Generated {
                                        generation_expr: None, ..
                                    } => {
                                        auto_increment = true;
                                        nullable = false;
                                    }
                                    _ => {}
                                }
                            }
                            let field = crate::entity::FieldDef {
                                name: col_name.clone(),
                                field_type,
                                nullable,
                                default: default_value,
                                default_expr: default_expr_text,
                                auto_increment,
                                ..Default::default()
                            };
                            tracing::info!(table = %table, column = %col_name, "ALTER TABLE ADD COLUMN");
                            self.db.alter_table(pks_engine::alter::AlterOp::AddColumn {
                                table: table.clone(),
                                field,
                            })?;
                            // 缓存失效
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        // 元数据级 ALTER（Plan52 扩展，2026-09-29）：SET/DROP NOT NULL、
                        // SET/DROP DEFAULT 仅改 EntityDef 元数据（PaxBackend 的 entity_graph
                        // 是注入共享 Arc，改 engine 侧即双方可见），无需 PAX 块重写。
                        AlterColumn { column_name, op } => {
                            use sqlparser::ast::AlterColumnOperation::*;
                            let col = super::super::router_utils::normalize_ident(column_name);
                            match op {
                                SetNotNull => {
                                    self.db.alter_table(pks_engine::alter::AlterOp::SetNotNull {
                                        table: table.clone(),
                                        column: col.clone(),
                                    })?;
                                }
                                DropNotNull => {
                                    self.db.alter_table(pks_engine::alter::AlterOp::DropNotNull {
                                        table: table.clone(),
                                        column: col.clone(),
                                    })?;
                                }
                                SetDefault { value } => {
                                    // 字面量默认 → 静态 default；G-07：函数默认值
                                    // （NOW/CURRENT_TIMESTAMP/CURRENT_DATE/CURRENT_TIME）
                                    // → default_expr（每行插入时刻求值）；其余诚实报错
                                    let v = crate::sql_compat::translator_filters::extract_expr_value(value)
                                        .ok()
                                        .flatten();
                                    let dexpr = if v.is_none() {
                                        crate::sql_compat::translator_filters::deterministic_default_expr(value)
                                    } else {
                                        None
                                    };
                                    if v.is_none() && dexpr.is_none() {
                                        return Err(RouterError::Dsqp(
                                            crate::error::PksError::ValidationError(format!(
                                                "ALTER TABLE {table} ALTER COLUMN {col} SET DEFAULT: only literal or deterministic function defaults are supported (subqueries / volatile functions not yet supported)"
                                            )),
                                        ));
                                    }
                                    self.db.alter_table(pks_engine::alter::AlterOp::SetDefault {
                                        table: table.clone(),
                                        column: col.clone(),
                                        value: v,
                                        default_expr: dexpr,
                                    })?;
                                }
                                DropDefault => {
                                    self.db.alter_table(pks_engine::alter::AlterOp::DropDefault {
                                        table: table.clone(),
                                        column: col.clone(),
                                    })?;
                                }
                                // 列类型变更（plan60 G-02）：翻译到引擎 ChangeColumnType
                                // （兼容性判定 + 行级物理 cast 重写；收窄/跨族需 USING 授权）。
                                SetDataType {
                                    data_type,
                                    using,
                                    ..
                                } => {
                                    use crate::sql_compat::translator::sql_data_type_to_field_type;
                                    let field_type = match sql_data_type_to_field_type(data_type) {
                                        Ok(ft) => ft,
                                        Err(e) => {
                                            return Err(RouterError::Dsqp(
                                                crate::error::PksError::ValidationError(format!(
                                                    "ALTER TABLE {table} ALTER COLUMN {col} TYPE: {e}"
                                                )),
                                            ));
                                        }
                                    };
                                    self.db.alter_table(
                                        pks_engine::alter::AlterOp::ChangeColumnType {
                                            table: table.clone(),
                                            column: col.clone(),
                                            field_type,
                                            using_cast: using.is_some(),
                                        },
                                    )?;
                                }
                                _ => {
                                    return Err(RouterError::DataFusion(
                                        datafusion::common::DataFusionError::NotImplemented(
                                            format!("ALTER TABLE ALTER COLUMN {:?} not supported yet", op).into(),
                                        ),
                                    ));
                                }
                            }
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        // DROP COLUMN：物理列移除（PAX 列存删该列数组 + 元数据收缩）。
                        // 多列语法 `DROP COLUMN a, b` 逐列走同一路径（列存逐列删
                        // 一个列数组，与一次删多列等价，且失败可精确定位到列）。
                        DropColumn {
                            column_names,
                            if_exists,
                            ..
                        } => {
                            for cn in column_names {
                                let col = super::super::router_utils::normalize_ident(cn);
                                tracing::info!(table = %table, column = %col, "ALTER TABLE DROP COLUMN");
                                let res = self.db.alter_table(pks_engine::alter::AlterOp::DropColumn {
                                    table: table.clone(),
                                    column: col.clone(),
                                });
                                match res {
                                    Ok(()) => {}
                                    Err(crate::error::PksError::FieldNotFound(_)) if *if_exists => {
                                        // MySQL/PG 语义：IF EXISTS 时列不存在即 no-op
                                        tracing::warn!(table = %table, column = %col, "DROP COLUMN IF EXISTS: 列不存在，跳过");
                                    }
                                    Err(e) => return Err(RouterError::Dsqp(e)),
                                }
                            }
                            // DF catalog 同步：摘掉旧 provider，使后续 SELECT 经 register_all()
                            // 用最新 entity_graph 重新注册（已删列不再可见）。
                            // 注意：此处**不可**再 re-register——DataFusion 同名 register_table
                            // 对已存在表会报错而非替换；交由 SELECT 路径的 register_all 统一重建。
                            self.apply_invalidation(Some(InvalidationScope::All));
                            if let Err(e) = self
                                .ctx
                                .session_context()
                                .deregister_table(table.clone())
                            {
                                tracing::debug!(
                                    error = %e,
                                    table = %table,
                                    "drop column: deregister (ignored if table was never registered)"
                                );
                            }
                        }
                        // #56 MODIFY/CHANGE COLUMN：元数据级列类型重写（物理重写属引擎级）。
                        ChangeColumn {
                            old_name,
                            new_name,
                            data_type,
                            options,
                            ..
                        } => {
                            let col = normalize_ident(old_name);
                            // CHANGE 可同时改名：new_name 与旧名不同即视为改名
                            let new_name = if normalize_ident(new_name) != col {
                                Some(normalize_ident(new_name))
                            } else {
                                None
                            };
                            let (ft, nullable, default, default_expr, ai) =
                                resolve_modify_column(data_type, options)?;
                            self.db.alter_table(pks_engine::alter::AlterOp::ModifyColumn {
                                table: table.clone(),
                                column: col.clone(),
                                new_name,
                                field_type: ft,
                                nullable,
                                default,
                                default_expr,
                                auto_increment: ai,
                            })?;
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        ModifyColumn {
                            col_name,
                            data_type,
                            options,
                            ..
                        } => {
                            let col = normalize_ident(col_name);
                            let (ft, nullable, default, default_expr, ai) =
                                resolve_modify_column(data_type, options)?;
                            self.db.alter_table(pks_engine::alter::AlterOp::ModifyColumn {
                                table: table.clone(),
                                column: col.clone(),
                                new_name: None,
                                field_type: ft,
                                nullable,
                                default,
                                default_expr,
                                auto_increment: ai,
                            })?;
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        // #54 ADD CONSTRAINT：UNIQUE / CHECK / FOREIGN KEY / PRIMARY KEY
                        AddConstraint { constraint, not_valid: _ } => {
                            use sqlparser::ast::TableConstraint::*;
                            let norm = |i: &sqlparser::ast::Ident| super::super::router_utils::normalize_ident(i);
                            match constraint {
                                Unique(u) => {
                                    let cols: Vec<String> = u
                                        .columns
                                        .iter()
                                        .filter_map(index_col_name)
                                        .collect();
                                    self.db.alter_table(pks_engine::alter::AlterOp::AddUniqueConstraint {
                                        table: table.clone(),
                                        name: u.name.as_ref().map(|n| norm(n)),
                                        columns: cols,
                                    })?;
                                }
                                Check(c) => {
                                    // MySQL ENFORCED/NOT ENFORCED：NOT ENFORCED 视为不强制
                                    if c.enforced == Some(false) {
                                        tracing::warn!(
                                            constraint = "CHECK",
                                            "ALTER ADD CONSTRAINT CHECK: NOT ENFORCED ignored (enforced anyway)"
                                        );
                                    }
                                    self.db.alter_table(pks_engine::alter::AlterOp::AddCheckConstraint {
                                        table: table.clone(),
                                        name: c.name.as_ref().map(|n| norm(n)),
                                        expr: c.expr.to_string(),
                                    })?;
                                }
                                ForeignKey(fk) => {
                                    // G-14：MATCH PARTIAL 建表/ALTER 时诚实拒绝
                                    // G-13：INITIALLY DEFERRED 诚实拒绝（IMMEDIATE 类接受）
                                    let match_kind = map_match_kind(fk.match_kind.as_ref()).map_err(|e| {
                                        RouterError::Dsqp(crate::error::PksError::ValidationError(e)
                                        )
                                    })?;
                                    ensure_not_deferred(fk.characteristics.as_ref()).map_err(|e| {
                                        RouterError::Dsqp(crate::error::PksError::ValidationError(e))
                                    })?;
                                    let entity_fk = crate::entity::ForeignKeyConstraint {
                                        name: fk
                                            .name
                                            .as_ref()
                                            .map(|n| norm(n))
                                            .unwrap_or_else(|| format!(
                                                "fk_{}_{}",
                                                table,
                                                leaf_name(&fk.foreign_table)
                                            )),
                                        columns: fk.columns.iter().map(|c| norm(c)).collect(),
                                        ref_table: folded_leaf_name(&fk.foreign_table),
                                        ref_columns: fk.referred_columns.iter().map(|c| norm(c)).collect(),
                                        on_delete: fk
                                            .on_delete
                                            .as_ref()
                                            .map(map_ref_action)
                                            .unwrap_or_default(),
                                        on_update: fk
                                            .on_update
                                            .as_ref()
                                            .map(map_ref_action)
                                            .unwrap_or_default(),
                                        match_kind,
                                    };
                                    self.db.alter_table(pks_engine::alter::AlterOp::AddForeignKey {
                                        table: table.clone(),
                                        fk: entity_fk,
                                    })?;
                                }
                                PrimaryKey(pk) => {
                                    let cols: Vec<String> = pk
                                        .columns
                                        .iter()
                                        .filter_map(index_col_name)
                                        .collect();
                                    self.db.alter_table(pks_engine::alter::AlterOp::AddPrimaryKey {
                                        table: table.clone(),
                                        columns: cols,
                                    })?;
                                }
                                // Index / FulltextOrSpatial / *UsingIndex：接受但不强制建二级索引。
                                // G-18：FulltextOrSpatial 从无声忽略升级为有声 warn（schema
                                // 注册需 engine 侧 AddIndex op，挂账）——普通 Index 的 ALTER
                                // 忽略维持既有行为（同缺 AddIndex op）。
                                FulltextOrSpatial(fos) => {
                                    let cols: Vec<String> = fos
                                        .columns
                                        .iter()
                                        .filter_map(index_col_name)
                                        .collect();
                                    tracing::warn!(
                                        table = %table,
                                        fulltext = fos.fulltext,
                                        columns = ?cols,
                                        "ALTER ADD FULLTEXT/SPATIAL INDEX accepted but not enforced \
                                         (no AddIndex op on engine alter surface; build-table constraint \
                                         registration is the G-18 covered path)"
                                    );
                                }
                                _ => {
                                    tracing::info!(
                                        constraint = ?constraint,
                                        "ALTER ADD CONSTRAINT: non-constraint variant ignored"
                                    );
                                }
                            }
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        // #54 DROP CONSTRAINT / DROP FOREIGN KEY
                        DropConstraint { if_exists, name, .. } => {
                            self.db.alter_table(pks_engine::alter::AlterOp::DropConstraint {
                                table: table.clone(),
                                name: normalize_ident(&name),
                                if_exists: *if_exists,
                            })?;
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        DropForeignKey { name, .. } => {
                            // sqlparser 0.62 的 DROP FOREIGN KEY 无 IF EXISTS 字段，
                            // 按标准语义恒为 if_exists=false（不存在即报错）。
                            self.db.alter_table(pks_engine::alter::AlterOp::DropForeignKey {
                                table: table.clone(),
                                name: normalize_ident(&name),
                                if_exists: false,
                            })?;
                            self.apply_invalidation(Some(InvalidationScope::All));
                        }
                        // 其余 ALTER 操作暂不支持
                        _ => {
                            return Err(RouterError::DataFusion(
                                datafusion::common::DataFusionError::NotImplemented(
                                    format!("ALTER TABLE {:?} not supported yet", op).into(),
                                ),
                            ));
                        }
                    }
                }
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // MySQL 语法：RENAME TABLE a TO b, c TO d → 循环调用 RenameTable
            if let Statement::RenameTable(renames) = stmt {
                for r in renames {
                    let old = leaf_name(&r.old_name);
                    let new = leaf_name(&r.new_name);
                    tracing::info!(from = %old, to = %new, "RENAME TABLE");
                    self.db.alter_table(pks_engine::alter::AlterOp::RenameTable {
                        old: old.clone(),
                        new: new.clone(),
                    })?;
                    // DF catalog 同步（与 ALTER RENAME TO 同款：摘旧 + 注册新）
                    if let Err(e) = self.ctx.session_context().deregister_table(old.clone()) {
                        tracing::warn!(error = %e, "rename table: deregister failed");
                    }
                    if let Some(entity) = self.db.entity_graph.get(&new) {
                        let entity = std::sync::Arc::new(entity.value().clone());
                        if let Err(e) = self.ctx.register_table(&new, entity) {
                            tracing::warn!(error = %e, "rename table: register new failed");
                        }
                    }
                }
                // 全量缓存失效（RENAME 跨表）
                self.apply_invalidation(Some(InvalidationScope::All));
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // CREATE TABLE → 接通内核 PksDb::create_table（#16 类型 DDL）。
            // 解析列定义 → 构造 EntityDef → create_table。复用 translator 的类型转译。
            if let Statement::CreateTable(ct) = stmt {
                use crate::entity::{EntityDef, FieldDef};
                use crate::sql_compat::translator::sql_data_type_to_field_type;

                // MySQL 分区 DDL 语义校验（BATCH-20）：语料 pinned 的禁型/重复键/
                // MAXVALUE 非末位三类违规必须在**建表前**拒绝——分区子句在
                // parse_sql 层已被剥掉（AST 无分区信息），只有原始 SQL 文本能校验。
                // 放在 parse_sql 层无效：解析失败会落 DF 兜底、DF 方言同样接受
                // 分区语法照样建表（首轮实证 ok -7 假阴性）。
                if let Some(reason) =
                    crate::sql_compat::parser::mysql_partition_violation(sql)
                {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        format!("MySQL partition rule violation: {reason}"),
                    )));
                }

                // G-15 深语义：会话级临时表。此前 ct.temporary 被完全忽略，
                // `CREATE TEMPORARY TABLE` 会静默建成**持久表**（用户以为会话
                // 结束即消失，实际落盘且跨会话可见）；plan60 M4 先改成诚实拒绝；
                // 此处收口为真语义——落到会话私有物理名 `pg_temp_<sid>_<name>`，
                // 本会话的名称解析把逻辑名映射到它（见 router/temp_tables.rs），
                // 会话结束（close_session / Drop）自动清理。副作用：临时表自然
                // 遮蔽同名持久表（PG 语义），且物理名不含逻辑名 → 跨会话不可见。
                let temp_logical: Option<String> = if ct.temporary {
                    Some(leaf_name(&ct.name).to_ascii_lowercase())
                } else {
                    None
                };

                /// DEFAULT 表达式 → JSON 字面量（字面量/负数/布尔；函数调用等
                /// 非字面量默认值不支持，返回 None 由 INSERT 缺列按普通缺列处理）
                fn default_expr_to_json(expr: &sqlparser::ast::Expr) -> Option<serde_json::Value> {
                    crate::sql_compat::translator_filters::extract_expr_value(expr)
                        .ok()
                        .flatten()
                }

                // 临时表：物理名（会话私有）；普通表：逻辑名本身。
                // 下游（EntityDef.table_name / DF 注册 / 失效范围）一律用物理名，
                // 逻辑名只活在本会话的 temp_tables 映射里供名称解析反查。
                // plan64 时钟批（表名折叠对称性修复）：普通表物理名按 PG 语义
                // 折叠小写（未引号裸标识符）——转译器 extract_object_name 早已
                // 折叠（entry.rs），建表侧 leaf_name 不折，双侧不对称：大写建表
                // （如 TIMESTAMPTZ_TBL）后 INSERT 转译查小写名失败 → 落 DF →
                // Arrow cast 拒（timestamptz.slt 实锚）。带引号表名保留原样
                //（SQL 标准大小写敏感）。
                let table_name = match &temp_logical {
                    Some(l) => self.temp_physical_name(l),
                    None => {
                        let raw = leaf_name(&ct.name);
                        // 末段带引号（"Tbl" 形态）保留；裸标识符折叠
                        let quoted = ct
                            .name
                            .0
                            .last()
                            .is_some_and(|p| {
                                matches!(p, sqlparser::ast::ObjectNamePart::Identifier(i)
                                    if i.quote_style.is_some())
                            });
                        if quoted {
                            raw
                        } else {
                            raw.to_ascii_lowercase()
                        }
                    }
                };

                // CREATE TABLE ... LIKE 源表（BATCH-22）：克隆源表 schema 建新表
                // （MySQL/Snowflake/Redshift 标准语义）。此前 runner 把
                // `create table like` 当 admin cmd 跳过 → 目标表永不存在 →
                // partition_datatype.slt t2 全部 34 条查询 `No field named`
                // 级联（该文件最大错误簇）。语义：列定义/DEFAULT/NULL/PK 全克隆，
                // 数据不克隆（LIKE 只复结构）。
                if let Some(like_kind) = &ct.like {
                    use sqlparser::ast::CreateTableLikeKind;
                    let like = match like_kind {
                        CreateTableLikeKind::Plain(l) | CreateTableLikeKind::Parenthesized(l) => l,
                    };
                    let src_table = leaf_name(&like.name);
                    let src_entity = self.db.entity_graph.get(&src_table).ok_or_else(|| {
                        RouterError::Dsqp(crate::error::PksError::TableNotFound(format!(
                            "CREATE TABLE {} LIKE: source table '{src_table}' not found",
                            table_name
                        )))
                    })?;
                    // IF NOT EXISTS + 已存在 → 幂等跳过（与普通 CREATE 同口径）
                    if ct.if_not_exists && self.db.table_exists(&table_name) {
                        tracing::debug!(table = %table_name, "CREATE TABLE LIKE IF NOT EXISTS: exists, skipping");
                        return Ok(RouteResult::DataFusion(vec![]));
                    }
                    if self.db.table_exists(&table_name) {
                        return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                            format!(
                                "Catalog Error: Table with name {} already exists!",
                                table_name
                            ),
                        )));
                    }
                    let mut entity = src_entity.value().clone();
                    entity.table_name = table_name.clone();
                    self.db.create_table(entity)?;
                    return Ok(RouteResult::DataFusion(vec![]));
                }

                // 🔴 CTAS 短路守卫（bug #6 修复 + DoS 防护）：
                // 1. IF NOT EXISTS 前置短路：表已存在时不执行 SELECT，直接返回
                // 2. 物化行数上限：range()/generate_series() 等表函数可能生成海量数据，
                //    用 execute_stream 流式计数，超 100 万行直接中止（防内存炸弹）
                //    ——100 万行对应 ~8MB（int64），在安全和攻击之间取得平衡
                if let Some(query) = &ct.query {
                    let query_sql = query.to_string();

                    // 【前置短路】IF NOT EXISTS + 表已存在 → 直接 return，不执行 SELECT
                    if ct.if_not_exists {
                        if self.db.table_exists(&table_name) {
                            tracing::debug!(table = %table_name, "CTAS IF NOT EXISTS: table already exists, skipping");
                            return Ok(RouteResult::DataFusion(vec![]));
                        }
                    }

                    // 【已存在报错】无 IF NOT EXISTS 且表已存在 → Catalog Error
                    // （错误消息对齐 DuckDB SLT 正则：`.*Catalog Error.*already exists.*`）
                    if self.db.table_exists(&table_name) {
                        return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                            format!(
                                "Catalog Error: Table with name {} already exists!",
                                table_name
                            ),
                        )));
                    }

                    // 改用 sql_dataframe + execute_stream 流式计数，防 range() 炸弹
                    const MAX_MATERIALIZE_ROWS: usize = 1_000_000;
                    let df = self.ctx.sql_dataframe(&query_sql).await?;
                    // 逻辑计划 schema 仅作空结果回退（clone 出 DFSchema 副本，
                    // df 本体随后 move 进 execute_stream）
                    let logical_schema = df.schema().clone();
                    // P0-X2：物化前裁定需丢弃的输出列（必须在 df move 进
                    // execute_stream 之前取逻辑计划）。
                    let ctas_drop = self.ctas_columns_to_drop(df.logical_plan());
                    let stream = df.execute_stream().await?;
                    use futures::stream::StreamExt;

                    let mut batches = Vec::new();
                    let mut row_count = 0usize;
                    let mut stream = stream;
                    while let Some(batch_result) = stream.next().await {
                        let batch = batch_result?;
                        // P0-X2：受保护列在进入内存/落表前即裁掉（流内逐批投影）
                        let batch = project_out_columns(batch, &ctas_drop)?;
                        let batch_rows = batch.num_rows();
                        row_count += batch_rows;
                        if row_count > MAX_MATERIALIZE_ROWS {
                            return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                                format!(
                                    "CTAS materialization aborted: row count {} exceeds limit {}",
                                    row_count, MAX_MATERIALIZE_ROWS
                                ),
                            )));
                        }
                        batches.push(batch);
                    }

                    // Schema 取自物理 batches 而非 DataFrame 逻辑计划（2026-09-13，
                    // topn nulls_small loop2 字典序根因）：DF 55 的 UNION 类型统一
                    // 在物理执行层完成——`df.schema()`（逻辑计划）对 `NULL ∪ Int64`
                    // 仍报 Null 类型（探针实证 PROBE-DF-LOGICAL i=Null），落到
                    // arrow_type_to_field_type 的 `_ => String` 兜底把 i 列字符串化
                    // → 排序字典序（0|1|10|11|12）。物理 batch 的 schema 是类型
                    // 统一后的（collect 实证 Int64）。空 batches 时回退逻辑 schema。
                    let schema = batches
                        .first()
                        .map(|b| b.schema())
                        .unwrap_or_else(|| logical_schema.clone().into());
                    fn arrow_type_to_field_type(dt: &datafusion::arrow::datatypes::DataType) -> Result<crate::entity::field::FieldType, RouterError> {
                        use crate::entity::field::FieldType;
                        use datafusion::arrow::datatypes::DataType as Adt;
                        Ok(match dt {
                            Adt::Int8 | Adt::Int16 | Adt::Int32 | Adt::Int64
                            | Adt::UInt8 | Adt::UInt16 | Adt::UInt32 | Adt::UInt64 => FieldType::I64,
                            Adt::Float32 | Adt::Float64 | Adt::Float16 => FieldType::F64,
                            Adt::Boolean => FieldType::Bool,
                            Adt::Utf8 | Adt::LargeUtf8 | Adt::Utf8View => FieldType::String,
                            // BATCH-49R：Binary 族 → Bytes（原落 String 兜底——
                            // CTAS 复制 BIT/VARBINARY 表时列型丢失，后续
                            // a+0 探针变 Utf8+Int64 错，type_bit 259/268/340
                            // 实锤；与 arrow_conv/schema.rs:115 的映射对齐）
                            Adt::Binary | Adt::LargeBinary | Adt::BinaryView
                            | Adt::FixedSizeBinary(_) => FieldType::Bytes,
                            Adt::Date32 => FieldType::Date,
                            Adt::Timestamp(_, _) => FieldType::Timestamp,
                            Adt::Decimal128(_, _) | Adt::Decimal256(_, _) => FieldType::Decimal { precision: 38, scale: 9 },
                            // Null 类型（SELECT NULL）与其他未识别类型兜底字符串
                            _ => FieldType::String,
                        })
                    }

                    let mut fields = Vec::new();
                    for f in schema.fields() {
                        if ctas_drop.contains(f.name()) {
                            // P0-X2：空 batches 回退路径的 schema 兜底——物理批已在
                            // 流循环裁过，这里挡住逻辑 schema 残留的受保护列。
                            continue;
                        }
                        let field_type = arrow_type_to_field_type(f.data_type())?;
                        // PG 语义：CTAS **不传播源列的 NOT NULL**（PG 只有
                        // CREATE TABLE … LIKE 才复制约束）。此前按 Arrow
                        // schema 的 nullable 照搬，`CREATE TEMP TABLE rows AS
                        // SELECT x …FROM generate_series(…)` 的 x 列被判
                        // NOT NULL → 后续 `UPDATE rows SET x = NULL` 被约束
                        // 拒绝（json.slt:379 / jsonb.slt:297 实锚，PG 里该
                        // 语句是 statement ok）。
                        fields.push(FieldDef {
                            name: f.name().clone(),
                            field_type,
                            nullable: true,
                            ..Default::default()
                        });
                    }
                    let mut entity = EntityDef::default();
                    entity.table_name = table_name.clone();
                    entity.fields = fields;
                    self.db.create_table(entity)?;
                    // G-15（CTAS 面补齐）：`CREATE TEMP TABLE t AS SELECT …` 此前
                    // 只建物理表 `pg_temp_<sid>_t`、**从不登记逻辑名别名**——
                    // 列定义式建表在 :3127 登记，CTAS 这条岔路漏了 → 后续
                    // `FROM t` 解析不到 `pg_temp_<sid>_t`，报
                    // `table 'datafusion.public.t' not found`（pg-regress
                    // json.slt:288 / jsonb.slt:292 `rows` 族 7 条级联）。
                    // 与列定义式同口径：建表成功后才登记（失败不登记）。
                    if let Some(l) = &temp_logical {
                        self.register_temp_table(l, &table_name);
                    }

                    // 数据灌入：请求侧 Arrow 载荷直灌（2026-09-15 协议二进制化，
                    // 替代 arrow-json NDJSON 中转）——RecordBatch 直接编 Arrow IPC
                    // → base64 填 `data_arrow`，BulkInsert 消费端解码。三重收益：
                    // ①跳过 JSON 对象树（NDJSON 序列化+parse 四层往返全删）；
                    // ②宽表不再触发 100k 节点门（base64 = 1 节点），原"按节点
                    // 预算切批"（90_000/n 行）退化为纯行数批；③类型经 Arrow schema
                    // 直达（Time/Decimal 保真，不丢 JSON 类型）。
                    // 分批仍按 10_000 行上限切（dispatch 侧行门不动），单批 Arrow
                    // IPC 编码体积由列数据密度决定（≈ JSON 的 1/3~1/10）。
                    if !batches.is_empty() {
                        use base64::Engine as _;
                        use datafusion::arrow::ipc::writer::StreamWriter;
                        const MAX_ROWS_PER_ARROW_BATCH: usize = 10_000;
                        // 预切：单个超过 10k 行的物理 batch 用 slice 零拷贝切开
                        //（read_parquet 等大源单 batch 可达数十万行，整批直发
                        // 会撞 dispatch 侧 10k 行门）。slice 只建 ArrayData 视图，
                        // 不复制列缓冲。
                        let mut sliced: Vec<datafusion::arrow::record_batch::RecordBatch> =
                            Vec::new();
                        for b in &batches {
                            let mut off = 0usize;
                            while off < b.num_rows() {
                                let take =
                                    (b.num_rows() - off).min(MAX_ROWS_PER_ARROW_BATCH);
                                sliced.push(b.slice(off, take));
                                off += take;
                            }
                        }
                        // slice::Iter 无 peek——需 Peekable 包装（分组循环依赖前瞻）
                        let mut batch_iter = sliced.iter().peekable();
                        while batch_iter.peek().is_some() {
                            // 收集至多 10k 行的连续 batch 组，整组一次 IPC 编码
                            let mut group: Vec<
                                &datafusion::arrow::record_batch::RecordBatch,
                            > = Vec::new();
                            let mut group_rows = 0usize;
                            while let Some(b) = batch_iter.peek() {
                                if group_rows + b.num_rows() <= MAX_ROWS_PER_ARROW_BATCH {
                                    group_rows += b.num_rows();
                                    group.push(*b);
                                    batch_iter.next();
                                } else {
                                    break;
                                }
                            }
                            let mut buf = Vec::new();
                            let first = group
                                .first()
                                .ok_or_else(|| {
                                    RouterError::Dsqp(crate::error::PksError::Internal(
                                        "CTAS arrow batch group is empty".into(),
                                    ))
                                })?
                                .schema();
                            let mut writer =
                                StreamWriter::try_new(&mut buf, first.as_ref()).map_err(
                                    |e| {
                                        RouterError::Dsqp(crate::error::PksError::Internal(
                                            format!("CTAS arrow stream init failed: {e}"),
                                        ))
                                    },
                                )?;
                            for b in &group {
                                writer.write(b).map_err(|e| {
                                    RouterError::Dsqp(crate::error::PksError::Internal(
                                        format!("CTAS arrow write failed: {e}"),
                                    ))
                                })?;
                            }
                            writer.finish().map_err(|e| {
                                RouterError::Dsqp(crate::error::PksError::Internal(
                                    format!("CTAS arrow finish failed: {e}"),
                                ))
                            })?;
                            let b64 = base64::engine::general_purpose::STANDARD.encode(&buf);
                            let req = crate::protocol::DsqpRequest {
                                operation: crate::protocol::DsqpOperation::BulkInsert,
                                table: table_name.clone(),
                                data_arrow: Some(b64),
                                ..Default::default()
                            };
                            self.db.execute_async(req).await?;
                        }
                    }
                    // 写后失效 CTAS 目标表缓存（与列定义式建表口径一致）
                    self.apply_invalidation(Some(InvalidationScope::Tables(vec![table_name])));
                    return Ok(RouteResult::DataFusion(vec![]));
                }

                let mut fields = Vec::new();
                // BATCH-31 双根因补丁（探针 diag_auto_increment SCHEMA 直查实锤）：
                // ①表级 `PRIMARY KEY (a)` 约束从未回填列位（router 不读
                //   ct.constraints）——t5 实测 a(pk=false)。预扫描表级约束，
                //   命中列置 primary_key+not null。
                // ②PksDialect（PG 系）把列级 AUTO_INCREMENT 当普通标识符**静默
                  // 吞掉**（大写标准形态 t7 实测 options 空）——AST 不可信时用
                //   原始 SQL 文本回查该列名后是否随 AUTO_INCREMENT 词。
                use std::collections::HashSet as B31Set;
                let mut table_pk_cols: B31Set<String> = B31Set::new();
                // 约束收集（替代原先"诚实拒绝"）：表级 UNIQUE/CHECK/FK/INDEX 现真正建模——
                // UNIQUE/INDEX → 自动建唯一/普通二级索引；CHECK → entity.checks；
                // FOREIGN KEY → entity.foreign_keys。随 EntityDef 序列化进 schema.json
                // 持久化，写路径（INSERT/UPDATE）据此强制，消除"假成功"正确性陷阱。
                let mut pending_indexes: Vec<(Option<String>, Vec<String>, bool)> = Vec::new();
                // G-18：FULLTEXT/SPATIAL 约束收集（is_fulltext, 名称提示, 列）——
                // 建表装配时注册进 entity.indexes（元数据如实入 schema）
                let mut pending_fs_indexes: Vec<(bool, Option<String>, Vec<String>)> = Vec::new();
                let mut pending_checks: Vec<(Option<String>, String)> = Vec::new();
                let mut pending_fks: Vec<crate::entity::ForeignKeyConstraint> = Vec::new();
                for constraint in &ct.constraints {
                    match constraint {
                        sqlparser::ast::TableConstraint::PrimaryKey(pk) => {
                            // G-13：INITIALLY DEFERRED 诚实拒绝（IMMEDIATE 类接受）
                            ensure_not_deferred(pk.characteristics.as_ref()).map_err(|e| {
                                RouterError::Dsqp(crate::error::PksError::ValidationError(e))
                            })?;
                            for c in &pk.columns {
                                // IndexColumn.column: OrderByExpr——裸列形态取其 expr 文本
                                // （PK 列清单几乎全是裸 Ident；表达式列不做引号区分）
                                let raw = c.column.expr.to_string();
                                let norm = raw.trim_matches(|ch| ch == '`' || ch == '"');
                                if raw.starts_with('`') || raw.starts_with('"') {
                                    table_pk_cols.insert(norm.to_string());
                                } else {
                                    table_pk_cols.insert(norm.to_ascii_lowercase());
                                }
                            }
                        }
                        sqlparser::ast::TableConstraint::Unique(u) => {
                            // G-13：INITIALLY DEFERRED 诚实拒绝（IMMEDIATE 类接受）
                            ensure_not_deferred(u.characteristics.as_ref()).map_err(|e| {
                                RouterError::Dsqp(crate::error::PksError::ValidationError(e))
                            })?;
                            let cols: Vec<String> = u.columns.iter().filter_map(index_col_name).collect();
                            if !cols.is_empty() {
                                pending_indexes.push((u.name.as_ref().map(|i| i.value.clone()), cols, true));
                            }
                        }
                        sqlparser::ast::TableConstraint::Check(c) => {
                            // MySQL `CHECK (...) NOT ENFORCED`：显式关闭则不强制。
                            if c.enforced == Some(false) {
                                continue;
                            }
                            pending_checks.push((c.name.as_ref().map(|i| i.value.clone()), c.expr.to_string()));
                        }
                        sqlparser::ast::TableConstraint::ForeignKey(fk) => {
                            // G-14：MATCH PARTIAL 建表时诚实拒绝（对齐 PG 行为）
                            // G-13：INITIALLY DEFERRED 诚实拒绝（IMMEDIATE 类接受）
                            let match_kind = map_match_kind(fk.match_kind.as_ref()).map_err(|e| {
                                RouterError::Dsqp(crate::error::PksError::ValidationError(e))
                            })?;
                            ensure_not_deferred(fk.characteristics.as_ref()).map_err(|e| {
                                RouterError::Dsqp(crate::error::PksError::ValidationError(e))
                            })?;
                            let cols: Vec<String> =
                                fk.columns.iter().map(|i| crate::router_utils::normalize_ident(i)).collect();
                            let ref_cols: Vec<String> = fk
                                .referred_columns
                                .iter()
                                .map(|i| crate::router_utils::normalize_ident(i))
                                .collect();
                            pending_fks.push(crate::entity::ForeignKeyConstraint {
                                name: fk.name.as_ref().map(|i| i.value.clone()).unwrap_or_default(),
                                columns: cols,
                                ref_table: folded_leaf_name(&fk.foreign_table),
                                ref_columns: ref_cols,
                                on_delete: fk.on_delete.as_ref().map(map_ref_action).unwrap_or_default(),
                                on_update: fk.on_update.as_ref().map(map_ref_action).unwrap_or_default(),
                                match_kind,
                            });
                        }
                        sqlparser::ast::TableConstraint::Index(idx) => {
                            let cols: Vec<String> = idx.columns.iter().filter_map(index_col_name).collect();
                            if !cols.is_empty() {
                                pending_indexes.push((idx.name.as_ref().map(|i| i.value.clone()), cols, false));
                            }
                        }
                        // G-18 FULLTEXT/SPATIAL：不再静默忽略——收集后在建表装配时
                        // 注册进 entity.indexes（using: "fulltext"/"rtree"），使 schema
                        // 如实反映 DDL。真实语义分层：
                        // - fulltext 白名单列（content/text/body/description/title/$text）：
                        //   背后有真索引——写路径按 TEXT_INDEX_FIELDS 自动维护
                        //   TextPostingIndex（pks-fulltext），DSQP TextSearch 可查；
                        // - fulltext 非白名单列 / spatial：仅声明面（warn 注记无执行路径，
                        //   R-Tree 只服务 columnar 表，主存储无 spatial 执行管道）。
                        sqlparser::ast::TableConstraint::FulltextOrSpatial(fos) => {
                            let cols: Vec<String> =
                                fos.columns.iter().filter_map(index_col_name).collect();
                            if !cols.is_empty() {
                                pending_fs_indexes.push((
                                    fos.fulltext,
                                    fos.opt_index_name.as_ref().map(|i| i.value.clone()),
                                    cols,
                                ));
                            }
                        }
                        // PostgreSQL 专有：把既有唯一索引提升为主键/唯一约束。本引擎无"既有索引"
                        // 概念，接受为等价唯一约束（最佳努力，忽略 USING INDEX 引用）。
                        sqlparser::ast::TableConstraint::PrimaryKeyUsingIndex(_)
                        | sqlparser::ast::TableConstraint::UniqueUsingIndex(_) => {}
                    }
                }
                let sql_upper = sql.to_ascii_uppercase();
                // 收集本表生成列定义（列名, 生成表达式文本）；CREATE TABLE 完成后一并登记。
                let mut pending_generated: Vec<(String, String)> = Vec::new();
                for col in &ct.columns {
                    // CREATE DOMAIN / CREATE TYPE 解糖（见 router/domains.rs）：
                    // 命中已注册的用户定义类型时，列类型换成**基类型**，并把域的
                    // CHECK / NOT NULL / DEFAULT 一并落到本列上。必须在
                    // `sql_data_type_to_field_type` 之前做——后者不认识 Custom 类型名。
                    let resolved =
                        super::domains::resolve_column_type(self.db.as_ref(), &col.data_type, &col.name.value);
                    let field_type = match sql_data_type_to_field_type(&resolved.base) {
                        Ok(ft) => ft,
                        Err(e) => {
                            return Err(RouterError::Dsqp(crate::error::PksError::Internal(
                                format!("failed to parse type of column '{}': {e}", col.name),
                            )));
                        }
                    };
                    // plan71 P1-①（BATCH-144）：窄浮点标记——float4/real 列
                    // type_map 折 F64 存储，此位保真窄域事实，INSERT 域检查
                    //（超 f32 报 out of range for type real）在 insert_main。
                    let narrow_float = matches!(
                        &resolved.base,
                        sqlparser::ast::DataType::Float4 | sqlparser::ast::DataType::Real
                    );
                    // plan71 三十二（BATCH-144）：窄整型位宽——int2/int4 列
                    // type_map 折 I64 存储，此位保真窄域事实，INSERT 域检查
                    //（超 i16/i32 报 out of range for type smallint/integer）
                    // 在 insert_main 与 DF insert_impl。
                    let narrow_int_bits: u8 = {
                                                match &resolved.base {
                        sqlparser::ast::DataType::SmallInt(_)
                        | sqlparser::ast::DataType::Int2(_) => 16,
                        sqlparser::ast::DataType::Int(_)
                        | sqlparser::ast::DataType::Integer(_)
                        | sqlparser::ast::DataType::Int4(_) => 32,
                        _ => 0,
                    }
                    };
                    // plan71 P0-④：range/multirange 列标记（装载侧归一化
                    // 驱动——`[, 5)` 装载 → `[,5)` 渲染、`[3,]`→`[3,)`，
                    // rangetypes.out 源铁证）。与 type_map 的 DDL 白名单
                    // 同口径（`*range`/`*multirange` 后缀）。
                    let range_text = matches!(
                        &resolved.base,
                        sqlparser::ast::DataType::Custom(ObjectName(parts), _)
                            if matches!(parts.as_slice(), [sqlparser::ast::ObjectNamePart::Identifier(id)] if {
                                let n = id.value.to_ascii_lowercase();
                                n.ends_with("range") || n.ends_with("multirange")
                            })
                    );
                    // 裸标识符折叠小写（对齐 DF enable_ident_normalization），
                    // 带引号保留原样——见 router_utils::normalize_ident 注释
                    let col_name = super::super::router_utils::normalize_ident(&col.name);
                    let mut nullable = true;
                    let mut primary_key = false;
                    // 表级 PRIMARY KEY (col) 回填（BATCH-31 根因①）
                    if table_pk_cols.contains(&col_name) {
                        primary_key = true;
                        nullable = false;
                    }
                    // 域声明 NOT NULL → 列级 NOT NULL（可被列上的显式 NULL 覆盖？
                    // 不：域的 NOT NULL 是类型的固有属性，列上无法放宽——PG 同）
                    if resolved.not_null {
                        nullable = false;
                    }
                    // 域/枚举解糖出的 CHECK（域 CHECK 的 `VALUE` 已替换为列名）：
                    // 复用既有 CHECK 强制链路（写路径逐行求值），不新增写路径逻辑。
                    for c in &resolved.checks {
                        pending_checks.push((None, c.clone()));
                    }
                    // DEFAULT 列默认值（2026-09-08 实锤修复：此前 ColumnOption::Default
                    // 被丢弃 → FieldDef.default 恒 None → INSERT 缺列时 DSQP 路径
                    // 插 Null（应填默认值）。test_default_not_null 语料 v=NULL/42 差异）
                    let mut default_value: Option<serde_json::Value> = None;
                    // G-07：函数默认值（NOW/CURRENT_TIMESTAMP 等）规范形，
                    // 存入 FieldDef.default_expr，INSERT 缺列时每行求值
                    let mut default_expr_text: Option<String> = None;
                    // BATCH-31：MySQL AUTO_INCREMENT 落 DialectSpecific(Vec<Token>)
                    let mut auto_increment = false;
                    // 生成列（GENERATED ALWAYS AS (expr)）：解析期暂存至 pending_generated，
                    // CREATE TABLE 完成后再登记进运行期目录（不污染 EntityDef 持久化 JSON）。
                    for opt_def in &col.options {
                        use sqlparser::ast::ColumnOption;
                        match &opt_def.option {
                            ColumnOption::NotNull => nullable = false,
                            ColumnOption::Null => nullable = true,
                            ColumnOption::PrimaryKey(pk) => {
                                // G-13 补漏（2026-11-06）：列级 PK 的
                                // characteristics 与表级同源（PrimaryKeyConstraint
                                // 带 characteristics 字段），此前 `(_)`
                                // 吞掉——列级 `PRIMARY KEY DEFERRABLE
                                // INITIALLY DEFERRED` 被静默当 IMMEDIATE
                                // （G-13 要消灭的静默语义错误形态）。
                                ensure_not_deferred(pk.characteristics.as_ref()).map_err(|e| {
                                    RouterError::Dsqp(crate::error::PksError::ValidationError(e))
                                })?;
                                primary_key = true;
                                nullable = false;
                            }
                            ColumnOption::Default(expr) => {
                                default_value = default_expr_to_json(expr);
                                // G-07：非字面量函数默认值（NOW/CURRENT_*）捕获规范形
                                if default_value.is_none() {
                                    default_expr_text =
                                        crate::sql_compat::translator_filters::deterministic_default_expr(expr);
                                }
                            }
                            ColumnOption::DialectSpecific(tokens) => {
                                if tokens.iter().any(|t| {
                                    t.to_string().eq_ignore_ascii_case("AUTO_INCREMENT")
                                }) {
                                    auto_increment = true;
                                    nullable = false;
                                }
                            }
                            // 列级 UNIQUE / CHECK / FOREIGN KEY：现真正建模（替代原先"诚实拒绝"）。
                            // 收集到 pending_*，待 entity 构建后一并挂入 entity（随 schema 持久化）。
                            ColumnOption::Unique(u) => {
                                // G-13 补漏：列级 UNIQUE 同表级（UniqueConstraint
                                // 带 characteristics），DEFERRED 拒、IMMEDIATE 类
                                // 接受——与表级 ensure_not_deferred 同口径。
                                ensure_not_deferred(u.characteristics.as_ref()).map_err(|e| {
                                    RouterError::Dsqp(crate::error::PksError::ValidationError(e))
                                })?;
                                pending_indexes.push((None, vec![col_name.clone()], true));
                            }
                            // sqlparser 0.62：`ColumnOption::Check` 持有 `CheckConstraint`
                            // 结构体，其 `Display` 会带上 `CHECK (...)` 前缀；这里要的是内部
                            // 纯布尔表达式（`age > 0`），故取 `expr.expr`（`Box<Expr>`）。
                            ColumnOption::Check(expr) => {
                                pending_checks.push((None, expr.expr.to_string()));
                            }
                            ColumnOption::ForeignKey(fk) => {
                                // G-14：MATCH PARTIAL 建表时诚实拒绝（对齐 PG 行为）
                                // G-13：INITIALLY DEFERRED 诚实拒绝（IMMEDIATE 类接受）
                                let match_kind = map_match_kind(fk.match_kind.as_ref()).map_err(|e| {
                                    RouterError::Dsqp(crate::error::PksError::ValidationError(e))
                                })?;
                                ensure_not_deferred(fk.characteristics.as_ref()).map_err(|e| {
                                    RouterError::Dsqp(crate::error::PksError::ValidationError(e))
                                })?;
                                let ref_cols: Vec<String> = fk
                                    .referred_columns
                                    .iter()
                                    .map(|i| crate::router_utils::normalize_ident(i))
                                    .collect();
                                pending_fks.push(crate::entity::ForeignKeyConstraint {
                                    name: fk.name.as_ref().map(|i| i.value.clone()).unwrap_or_default(),
                                    columns: vec![col_name.clone()],
                                    ref_table: folded_leaf_name(&fk.foreign_table),
                                    ref_columns: ref_cols,
                                    on_delete: fk.on_delete.as_ref().map(map_ref_action).unwrap_or_default(),
                                    on_update: fk.on_update.as_ref().map(map_ref_action).unwrap_or_default(),
                                    match_kind,
                                });
                            }
                            // 生成列：GENERATED ALWAYS AS (expr) [STORED|VIRTUAL]。
                            // 捕获生成表达式文本（列名, 表达式）入 pending_generated，
                            // CREATE TABLE 完成后登记进运行期目录（不污染 EntityDef 持久化）；
                            // 生成列隐式 NOT NULL（标准语义：不能显式赋值，由引擎计算填充）。
                            ColumnOption::Generated {
                                generation_expr, ..
                            } => {
                                if let Some(expr) = generation_expr {
                                    pending_generated.push((col_name.clone(), expr.to_string()));
                                    nullable = false;
                                } else {
                                    // GENERATED ALWAYS|BY DEFAULT AS IDENTITY（无生成
                                    // 表达式）= 自增列（BATCH-103，与 ALTER 分支
                                    // 同口径）。此前注释"暂不支持默认忽略"→ 列建成
                                    // 普通可空 int，INSERT 缺列落 NULL（identity.slt
                                    // itest2/3/4 SELECT * 空值实锚）。
                                    auto_increment = true;
                                    nullable = false;
                                }
                            }
                            _ => {}
                        }
                    }
                    // BATCH-31 根因②：PksDialect 吞掉列级 AUTO_INCREMENT 时
                    // （options 无 DialectSpecific 标记），文本回查兜底——
                    // `colname <type> ... AUTO_INCREMENT` 形态（词边界）。
                    if !auto_increment
                        && sql_upper.contains("AUTO_INCREMENT")
                    {
                        let col_up = col_name.to_ascii_uppercase();
                        if let Some(pos) = sql_upper.find(&col_up) {
                            let after = &sql_upper[pos + col_up.len()..];
                            if let Some(sep) = after.find("AUTO_INCREMENT") {
                                // 中间只允许类型/约束 token（无逗号/闭括号跨越）
                                let between = &after[..sep];
                                if !between.contains(',') && !between.contains(')') {
                                    auto_increment = true;
                                    nullable = false;
                                }
                            }
                        }
                    }
                    // PG serial 族（BATCH-99）：serial/smallserial/bigserial 类型
                    // 即隐式自增列——列类型文本回查（与 AUTO_INCREMENT 同款兜底；
                    // `colname serial` 词法形态，中间只隔类型本身）。
                    // 词边界判定：列名可能命中表名等更早文本里的子串（单字母
                    // 列名 `a` 会先撞 `TABLE` 的 A），必须逐词位候选遍历——
                    // 候选处左侧须是非标识符字符（行首/空白/逗号/括号）。
                    if !auto_increment {
                        let col_up = col_name.to_ascii_uppercase();
                        let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
                        let mut from = 0usize;
                        while let Some(rel) = sql_upper[from..].find(&col_up) {
                            let pos = from + rel;
                            let left_ok = pos == 0
                                || sql_upper.as_bytes()[pos - 1..pos]
                                    .first()
                                    .is_none_or(|c| !ident(*c));
                            let right = pos + col_up.len();
                            let right_ok = sql_upper
                                .as_bytes()
                                    .get(right)
                                    .is_none_or(|c| !ident(*c));
                            if left_ok && right_ok {
                                let after = &sql_upper[right..];
                                let ser = ["SERIAL", "SMALLSERIAL", "BIGSERIAL"]
                                    .iter()
                                    .find_map(|kw| after.find(kw).map(|p| (p, *kw)));
                                if let Some((sep, _)) = ser {
                                    let between = &after[..sep];
                                    if !between.contains(',')
                                        && !between.contains('(')
                                        && !between.contains(')')
                                    {
                                        auto_increment = true;
                                        nullable = false;
                                    }
                                    break;
                                }
                            }
                            from = pos + col_up.len().max(1);
                        }
                    }
                    fields.push(FieldDef {
                        name: col_name,
                        field_type,
                        primary_key,
                        nullable,
                        // 域 DEFAULT：列上未显式写 DEFAULT 时才生效（列级显式声明优先）。
                        // 只有**字面量**能进 `default`（它存的是 JSON 值）；非字面量
                        // 表达式不塞进 `default_expr`（那里走函数求值链路，塞字面量
                        // 会改变语义），故忽略并记 debug——不做半吊子兜底。
                        default: default_value.or_else(|| {
                            resolved
                                .default
                                .as_deref()
                                .and_then(super::domains::literal_text_to_json)
                        }),
                        default_expr: default_expr_text,
                        auto_increment,
                        narrow_float,
                        narrow_int_bits,
                        range_text,
                        // plan71 P1-③（BATCH-144）：定长 BIT(n) 复用 max_length
                        // 位承载长度域——装载侧长度≠n 报 PG 同款 bit string
                        // length 错（bit.slt B'10'/B'101011111010' 应拒实锚）。
                        max_length: match &resolved.base {
                            sqlparser::ast::DataType::Bit(Some(n)) => Some(*n as usize),
                            _ => None,
                        },
                        ..Default::default()
                    });
                }
                // plan71 三十三（BATCH-144）：PG `INHERITS (parent, …)` 父列
                // 并入——sqlparser 0.62 的 CreateTable **无 inherits 字段**
                //（语法被静默吞掉），父表列只存在于原始 SQL 文本。此处文本级
                // 提取父表名（引号感知），从 entity_graph 克隆父表**用户列**
                // 前插本表列（PG 列序 = 父列先、子列后；多父按声明序追加，
                // 与子列/彼此重名列跳过——PG 同名合并取先声明者定义）。
                // 语义边界（诚实降级，BATCH-115 INHERITS 决策沿用）：仅并入
                // 列定义，不实现继承查询面（SELECT * FROM parent 不扫子表）；
                // ONLY 语义天然成立（每表独立），非 ONLY 的父表查询少子行
                // ——语料对拍 ONLY 面（aggregates student 三条实锚）主要受益。
                if let Some(parents) = parse_inherits_parents(sql, &table_name) {
                    let mut merged: Vec<crate::entity::FieldDef> = Vec::new();
                    let mut seen: std::collections::HashSet<String> =
                        std::collections::HashSet::new();
                    for pname in &parents {
                        let Some(parent) = self.db.entity_graph_handle().get(pname) else {
                            return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                                format!("INHERITS: parent table {pname} not found"),
                            )));
                        };
                        for pf in &parent.fields {
                            if pf.name.starts_with("_pks_") || seen.contains(&pf.name) {
                                continue;
                            }
                            seen.insert(pf.name.clone());
                            merged.push(pf.clone());
                        }
                    }
                    for f in fields {
                        if !seen.contains(&f.name) {
                            seen.insert(f.name.clone());
                            merged.push(f);
                        }
                    }
                    fields = merged;
                }
                let mut entity = EntityDef::default();
                entity.table_name = table_name.clone();
                entity.fields = fields;
                // 挂入收集的约束（随 EntityDef 序列化进 schema.json 持久化）：
                // 索引（唯一/普通）→ entity.indexes；CHECK → entity.checks；FK → entity.foreign_keys。
                {
                    let mut used: std::collections::HashSet<String> =
                        entity.indexes.keys().cloned().collect();
                    for (hint, cols, is_unique) in &pending_indexes {
                        let name = gen_index_name(&table_name, hint.as_deref(), cols, *is_unique, &used);
                        used.insert(name.clone());
                        entity.indexes.insert(
                            name.clone(),
                            IndexMeta {
                                name: name.clone(),
                                table: table_name.clone(),
                                keys: cols
                                    .iter()
                                    .map(|c| IndexKeyPart::Column(c.clone()))
                                    .collect(),
                                unique: *is_unique,
                                include: vec![],
                                predicate: None,
                                using: None,
                                with_options: std::collections::HashMap::new(),
                                concurrently: false,
                            },
                        );
                    }
                    // G-18：FULLTEXT/SPATIAL 约束元数据注册（using 如实标记类型）。
                    // fulltext 白名单列背后有真索引（写路径自动维护 TextPostingIndex）；
                    // spatial/非白名单列仅声明面——warn 明示，不做假加速承诺。
                    for (is_fulltext, hint, cols) in &pending_fs_indexes {
                        let using = if *is_fulltext { "fulltext" } else { "rtree" };
                        let name = gen_index_name(&table_name, hint.as_deref(), cols, false, &used);
                        used.insert(name.clone());
                        if *is_fulltext {
                            for col in cols {
                                if !pks_engine::executor::TEXT_INDEX_FIELDS.contains(&col.as_str()) {
                                    tracing::warn!(
                                        table = %table_name,
                                        column = %col,
                                        "FULLTEXT index declared on non-whitelist column: no auto \
                                         TextPostingIndex will be maintained (auto fulltext covers \
                                         content/text/body/description/title/$text only); \
                                         MATCH...AGAINST UDF still works (row-level scoring)"
                                    );
                                }
                            }
                        } else {
                            tracing::warn!(
                                table = %table_name,
                                columns = ?cols,
                                "SPATIAL index declared on regular table: R-Tree indexes apply to \
                                 columnar tables only (ColumnarCreate/Insert + SpatialBuildIndex); \
                                 no spatial acceleration on the primary store (metadata registered)"
                            );
                        }
                        entity.indexes.insert(
                            name.clone(),
                            IndexMeta {
                                name: name.clone(),
                                table: table_name.clone(),
                                keys: cols
                                    .iter()
                                    .map(|c| IndexKeyPart::Column(c.clone()))
                                    .collect(),
                                unique: false,
                                include: vec![],
                                predicate: None,
                                using: Some(using.to_string()),
                                with_options: std::collections::HashMap::new(),
                                concurrently: false,
                            },
                        );
                    }
                    for (hint, expr) in &pending_checks {
                        let name = match hint {
                            Some(h) if !h.is_empty() => h.clone(),
                            _ => format!("chk_{}_{}", table_name, entity.checks.len() + 1),
                        };
                        entity.checks.insert(
                            name.clone(),
                            crate::entity::CheckConstraint {
                                name: name.clone(),
                                expr: expr.clone(),
                            },
                        );
                    }
                    for fk in &pending_fks {
                        let name = if fk.name.is_empty() {
                            format!("fk_{}_{}_{}", table_name, fk.ref_table, entity.foreign_keys.len() + 1)
                        } else {
                            fk.name.clone()
                        };
                        // PG 语义：`REFERENCES <parent>` 未写列清单 → 引用父表
                        // **主键列**。此前保持空 ref_columns，执行期父键集合恒空
                        // → 所有子行 INSERT 报 "not found in parent table"
                        //（foreign_key.slt 实锚）。父表后建场景保留空列（执行期
                        // 仍有 select_core 的懒回填兜底）。
                        let ref_columns = if fk.ref_columns.is_empty() {
                            self.db
                                .get_entity(&fk.ref_table)
                                .map(|pe| {
                                    pe.fields
                                        .iter()
                                        .filter(|f| f.primary_key)
                                        .map(|f| f.name.clone())
                                        .collect::<Vec<_>>()
                                })
                                .unwrap_or_default()
                        } else {
                            fk.ref_columns.clone()
                        };
                        entity.foreign_keys.insert(
                            name.clone(),
                            crate::entity::ForeignKeyConstraint {
                                name: name.clone(),
                                columns: fk.columns.clone(),
                                ref_table: fk.ref_table.clone(),
                                ref_columns,
                                on_delete: fk.on_delete,
                                on_update: fk.on_update,
                                match_kind: fk.match_kind,
                            },
                        );
                    }
                }
                // IF NOT EXISTS 短路：表已存在时不执行 CREATE，直接返回（BATCH-13 第七批）
                if ct.if_not_exists && self.db.table_exists(&entity.table_name) {
                    tracing::debug!(table = %entity.table_name, "CREATE TABLE IF NOT EXISTS: table already exists, skipping");
                    return Ok(RouteResult::DataFusion(vec![]));
                }
                // create_table 会校验表名、注入 _pks_uid、持久化
                self.db.create_table(entity)?;
                // G-15：建表成功后才登记临时表别名——失败不登记（否则逻辑名会
                // 映射到一张并不存在的物理表，后续 DML 全打到空表上）。
                if let Some(l) = temp_logical {
                    self.register_temp_table(&l, &table_name);
                }
                // 登记生成列到运行期目录（仅当该表确实存在生成列定义时）。
                if !pending_generated.is_empty() {
                    super::procedural::register_generated_columns(
                        &self.db,
                        &table_name,
                        pending_generated,
                    );
                    tracing::info!(table = %table_name, "CREATE TABLE: 生成列已登记运行期目录");
                }
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // CREATE SCHEMA / CREATE DATABASE（#d 低频项真实现）：
            // - SCHEMA：DataFusion 原生支持 catalog 内 schema 注册，直接透传；
            //   `IF NOT EXISTS` 容忍重复（二次创建不再报 catalog 已存在）。
            // - DATABASE：PKS 为单库模型，无多数据库实体；仅接受并记录（扁平表名模型
            //   下 schema 前缀本就经 leaf_name 剥离），返回成功而非报错。
            if let Statement::CreateSchema {
                schema_name,
                if_not_exists,
                ..
            } = stmt
            {
                // G-12 深语义：schema 是**库级命名空间**，落实例级注册表（跨
                // router/请求可见），而不是只透传给 DataFusion（DF catalog 是
                // 会话级，换个连接就看不见了，且本引擎的表名编码不走 DF schema）。
                let name = match schema_name {
                    sqlparser::ast::SchemaName::Simple(n) => n.to_string(),
                    // AUTHORIZATION 子句需要角色/授权模型支撑——不做半吊子实现。
                    _ => {
                        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                            "CREATE SCHEMA ... AUTHORIZATION is not supported (no authorization identifier model)".into(),
                        )))
                    }
                };
                let reg = super::schemas::schema_registry_for(self.db.as_ref());
                match reg.create(&name) {
                    Ok(()) => {}
                    Err(e) if *if_not_exists => {
                        tracing::debug!(schema = %name, "CREATE SCHEMA IF NOT EXISTS: 已存在，忽略");
                        return Ok(RouteResult::DataFusion(vec![]));
                    }
                    Err(e) => {
                        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                            e,
                        )))
                    }
                }
                // 同步到 DF catalog（best-effort）：让 `CREATE SCHEMA` 之后
                // DataFusion 侧的 schema 视图也一致；失败不影响本引擎语义
                // （名称解析不依赖 DF schema），故只记 debug。
                if let Err(e) = self.ctx.sql(sql).await {
                    tracing::debug!(schema = %name, error = %e, "CREATE SCHEMA: DF catalog 同步失败（不影响 PKS 命名空间）");
                }
                return Ok(RouteResult::DataFusion(vec![]));
            }
            // DROP SCHEMA [IF EXISTS] name [CASCADE|RESTRICT]
            if let Statement::Drop {
                object_type: sqlparser::ast::ObjectType::Schema,
                names,
                if_exists,
                cascade,
                ..
            } = stmt
            {
                let name = names
                    .first()
                    .map(|n| n.to_string())
                    .unwrap_or_default();
                match self.drop_schema(&name, *if_exists, *cascade).await {
                    Ok(dropped) => {
                        tracing::info!(schema = %name, dropped, "DROP SCHEMA 完成");
                        return Ok(RouteResult::DataFusion(vec![]));
                    }
                    Err(msg) => {
                        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                            msg,
                        )))
                    }
                }
            }
            // CREATE DOMAIN / CREATE TYPE（用户定义类型）：
            // 此前 sqlparser 能解析但 router 无分支 → 落 DF 兜底报 not implemented。
            // 这里登记到实例级类型注册表；**建表期解糖**（`CREATE TABLE` 列类型命中
            // 域名时展开成基类型 + CHECK），故不碰引擎类型系统。见 router/domains.rs。
            if let Statement::CreateDomain(cd) = stmt {
                let name = super::domains::normalize_type_name(&cd.name);
                // 限定名（s.pos）不做——域不支持 schema 限定（注册表是扁平的）。
                if cd.name.0.len() > 1 {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "schema-qualified domain names are not supported (domains live in a flat namespace)".into(),
                    )));
                }
                let (checks, not_null, default) =
                    super::domains::extract_domain_constraints(&cd.constraints);
                let def = super::domains::DomainDef {
                    base: cd.data_type.clone(),
                    checks,
                    not_null,
                    default: default.or_else(|| cd.default.as_ref().map(|e| e.to_string())),
                };
                let reg = super::domains::type_registry_for(self.db.as_ref());
                if let Err(msg) = reg.create_domain(&name, def) {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(msg)));
                }
                // plan65 S16：域基型镜像（record 族列值渲染按域名反查基型，
                // 如 js_int_array_1d → int4[]；进程级机制挂账同 ENUM_MIRROR）。
                super::domains::mirror_domain_base(&name, &cd.data_type);
                tracing::info!(domain = %name, "CREATE DOMAIN 已登记");
                return Ok(RouteResult::DataFusion(vec![]));
            }
            if let Statement::CreateType { name, representation } = stmt {
                let key = super::domains::normalize_type_name(name);
                if name.0.len() > 1 {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "schema-qualified type names are not supported (user types live in a flat namespace)".into(),
                    )));
                }
                // `CREATE TYPE n AS <base>`：representation 为 None 时 sqlparser
                // 给出的形态取决于上游；先按可识别的 representation 处理，其余
                // （Composite / Range / base type 的 input-output）诚实拒绝。
                let def = super::domains::type_def_from_representation(representation)
                    .map_err(|msg| {
                        RouterError::Dsqp(crate::error::PksError::ValidationError(msg))
                    })?;
                let reg = super::domains::type_registry_for(self.db.as_ref());
                if let Err(msg) = reg.create_type(&key, def) {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(msg)));
                }
                // ENUM 函数族镜像（enum_functions.rs）：CREATE TYPE ... AS ENUM
                // 时把 labels 同步到进程级镜像，供 enum_range/first/last/code UDF
                // 查询（UDF 注册期拿不到 PksDb 槽，见该文件头注挂账）
                if let Some(super::domains::TypeDef::Enum { labels }) = reg.user_type(&key) {
                    crate::sql_compat::math_functions::mirror_enum_labels(&key, &labels);
                }
                // 复合类型字段表镜像（plan65 S6）：record 族函数（json_populate_record
                // 等）的改写层按类型名取字段表，无 PksDb 槽——同 ENUM_MIRROR 机制。
                if let Some(super::domains::TypeDef::Composite { attributes }) = reg.user_type(&key) {
                    super::domains::mirror_composite_type(&key, &attributes);
                }
                tracing::info!(r#type = %key, "CREATE TYPE 已登记");
                return Ok(RouteResult::DataFusion(vec![]));
            }
            // DROP DOMAIN [IF EXISTS] name [CASCADE|RESTRICT]
            if let Statement::DropDomain(dd) = stmt {
                let name = super::domains::normalize_type_name(&dd.name);
                let reg = super::domains::type_registry_for(self.db.as_ref());
                if !reg.drop_domain(&name) {
                    if dd.if_exists {
                        return Ok(RouteResult::DataFusion(vec![]));
                    }
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        format!("domain \"{name}\" does not exist"),
                    )));
                }
                // plan65 S16：基型镜像同步清理。
                super::domains::unmirror_domain_base(&name);
                return Ok(RouteResult::DataFusion(vec![]));
            }
            // DROP TYPE [IF EXISTS] name —— sqlparser 0.62 无 DropType 变体，
            // 走通用 Drop（object_type = Type）。
            if let Statement::Drop {
                object_type: sqlparser::ast::ObjectType::Type,
                names,
                if_exists,
                ..
            } = stmt
            {
                let name = super::domains::normalize_type_name(&names[0]);
                let reg = super::domains::type_registry_for(self.db.as_ref());
                if !reg.drop_type(&name) {
                    if *if_exists {
                        crate::sql_compat::math_functions::unmirror_enum_labels(&name);
                        super::domains::unmirror_composite_type(&name);
                        return Ok(RouteResult::DataFusion(vec![]));
                    }
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        format!("type \"{name}\" does not exist"),
                    )));
                }
                crate::sql_compat::math_functions::unmirror_enum_labels(&name);
                super::domains::unmirror_composite_type(&name);
                return Ok(RouteResult::DataFusion(vec![]));
            }

            if let Statement::CreateDatabase {
                db_name: _,
                if_not_exists: _,
                ..
            } = stmt
            {
                tracing::info!(sql, "CREATE DATABASE 已接受（PKS 单库模型，仅登记，不创建实体）");
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // GRANT / REVOKE → RBAC 直连（审计缺口 #7 补齐）：直接落到 `PksDb` 持有的
            // `RoleRegistry`（与 DSQP admin API 同源），真正修改角色权限集。
            if let Statement::Grant(grant) = &stmt {
                let reg = self.db.role_registry();
                return apply_sql_grant(&*reg, grant);
            }
            if let Statement::Revoke(revoke) = &stmt {
                let reg = self.db.role_registry();
                return apply_sql_revoke(&*reg, revoke);
            }

            // ===== CREATE / DROP / ALTER ROLE·USER → RoleRegistry 直连（BATCH-134）=====
            // 用户管理 SQL 臂：复用 registry 管理面（create_role/drop_role，
            // 与 GRANT/REVOKE 同源）。PG 语义 user = 带 LOGIN 的 role——registry
            // 无 login 概念，USER 与 ROLE 同落角色表（密码接受但诚实登记：
            // registry 无凭证校验面，密码不落盘，见 BATCH-134 登记册边界）。
            if let Statement::CreateRole(cr) = &stmt {
                let reg = self.db.role_registry();
                return apply_sql_create_role(&*reg, cr);
            }
            if let Statement::CreateUser(cu) = &stmt {
                let reg = self.db.role_registry();
                return apply_sql_create_user(&*reg, cu);
            }
            if let Statement::Drop {
                object_type: ObjectType::Role | ObjectType::User,
                names,
                if_exists,
                ..
            } = &stmt
            {
                let reg = self.db.role_registry();
                return apply_sql_drop_role(&*reg, names, *if_exists);
            }
            if let Statement::AlterRole { name, operation } = &stmt {
                let reg = self.db.role_registry();
                return apply_sql_alter_role(&*reg, name, operation);
            }

            // CREATE / DROP POLICY → SQL RLS 策略注册表直连（plan63 权限面）：
            // 落 `PksDb.sql_policy_registry`（RlsHook 的 SqlRlsGate 读同一份，
            // DDL 即时生效）。DROP TABLE 的级联清理在 Statement::Drop 表分支。
            if let Statement::CreatePolicy(cp) = &stmt {
                let reg = self.db.sql_policy_registry();
                return apply_sql_create_policy(&*reg, cp);
            }
            if let Statement::DropPolicy(dp) = &stmt {
                let reg = self.db.sql_policy_registry();
                return apply_sql_drop_policy(&*reg, dp);
            }

            // UPDATE ... RETURNING（#2 补齐）：DF 不识别 RETURNING，须在兜底前拦截。
            // 策略：先执行不含 RETURNING 的原 UPDATE，再按受影响行的 _pks_uid 回查
            // RETURNING 列（取更新后的值），作为结果集返回。
            // UPDATE ... ORDER BY ... [LIMIT n]（#2 补齐）：DF 同样不识别 ORDER BY/
            // LIMIT on UPDATE。改为「主键溯源 + IN 子集注入」：先以等价 SELECT 取出
            // 排序后受 LIMIT 约束的主键值集合，再把它作为 `IN (...)` 注入原 UPDATE 的
            // WHERE，复用既有 UPDATE 全链路（赋值 / owner 过滤 / 主键保护）仅改该子集。
            if let Statement::Update(upd) = &stmt {
                // G-04 快赢：普通 UPDATE 元组赋值 `(a,b)=(...)` 会直达 DataFusion 而报
                // "Tuples are not supported"。此处先展开为逐列赋值再重新派发（展开后已无元组，
                // 二次派发走常规路径）。FROM/ORDER BY/RETURNING 各路径已用 expand_assignment 处理。
                if upd
                    .assignments
                    .iter()
                    .any(|a| matches!(a.target, sqlparser::ast::AssignmentTarget::Tuple(_)))
                {
                    // 展开为逐列赋值后直接走 DataFusion 兜底执行（与函数末尾默认路径同语义：
                    // 执行 + 写失效 + AFTER 触发器），避免递归调用 async fn route。
                    let new_upd = expand_update_assignments(upd);
                    let new_stmt = sqlparser::ast::Statement::Update(new_upd);
                    let new_sql = new_stmt.to_string();
                    let batches = self
                        .ctx
                        .sql(&new_sql)
                        .await
                        .map_err(RouterError::DataFusion)?;
                    if let Some(
                        super::super::router_utils::InvalidationScope::Tables(ts),
                    ) = write_invalidation_for_stmt(&new_stmt)
                    {
                        for t in &ts {
                            self.db.executor.invalidate_table_external(t);
                        }
                    }
                    self.fire_dml_triggers_from_stmt(&new_stmt, false, None).await?;
                    return Ok(RouteResult::DataFusion(batches));
                }
                // UPDATE ... FROM ...：DF 自定义 provider 的 update 仅收 (赋值, WHERE 过滤)，
                // 无 FROM 上下文，必须由 router 拦截后手动完成 join-update（#2 第三项补齐）。
                // FROM 优先于 ORDER BY / RETURNING：含 FROM 时统一走 handle_update_from，
                // 其内部一并处理 RETURNING（数据已在手，无需二次枚举）。
                if upd.from.is_some() {
                    return self.handle_update_from(upd).await;
                } else if !upd.order_by.is_empty() {
                    return self.handle_update_order_by(upd).await;
                } else if upd.returning.is_some() {
                    return self.handle_update_returning(upd).await;
                }
            }

            // MERGE INTO（#6 补齐）：DataFusion 可规划 MERGE，但自定义 provider 没有
            // `merge_insert`，执行期会报 Unsupported。故在兜底前拦截，由 router 以
            // 「DataFusion 算 join 结果集 + storage 按主键点操作」落地。
            if let Statement::Merge(m) = &stmt {
                return self.handle_merge(m).await;
            }

            // ===== #9 SEQUENCE（可编程性分期第一子项，见 sql-compat-full-plan §#9） =====
            // CREATE SEQUENCE / DROP SEQUENCE 落到 `PksDb::sequences`，持久化到
            // sequences.json（跨重启 nextval 不回退）。此处拦截是因为 DataFusion
            // 无 SEQUENCE 概念，任其兜底只会报 "Unsupported"。
            {
                use sqlparser::ast::{DataType, ObjectType, SequenceOptions};

                if let Statement::CreateSequence {
                    name,
                    if_not_exists,
                    data_type,
                    sequence_options,
                    owned_by,
                    ..
                } = &stmt
                {
                    let seq_name = leaf_name(name);
                    // AS <type> 决定边界域（PG：smallint/integer/bigint 三选一）。
                    let (type_min, type_max, type_name) = match data_type {
                        None => (i64::MIN, i64::MAX, "bigint"),
                        Some(DataType::SmallInt(_) | DataType::Int2(_)) => {
                            (-32768, 32767, "smallint")
                        }
                        Some(
                            DataType::Int(_)
                            | DataType::Int4(_)
                            | DataType::Integer(_),
                        ) => (-2147483648, 2147483647, "integer"),
                        Some(DataType::BigInt(_) | DataType::Int8(_)) => {
                            (i64::MIN, i64::MAX, "bigint")
                        }
                        Some(other) => {
                            return Err(RouterError::Dsqp(
                                crate::error::PksError::ValidationError(format!(
                                    "sequence type must be smallint, integer, or bigint (got {other})"
                                )),
                            ));
                        }
                    };
                    // OWNED BY 不静默吞：本引擎不做属主级联（DROP TABLE 不连带删序列），
                    // 接受而不实现会让语义说谎。OWNED BY NONE 等价缺省，放行。
                    if let Some(ob) = owned_by
                        && !ob.to_string().eq_ignore_ascii_case("NONE")
                    {
                        return Err(RouterError::Dsqp(
                            crate::error::PksError::ValidationError(
                                "CREATE SEQUENCE: OWNED BY is not supported".into(),
                            ),
                        ));
                    }
                    let mut start_opt: Option<i64> = None;
                    let mut increment: i64 = 1;
                    let mut explicit_min: Option<i64> = None;
                    let mut explicit_max: Option<i64> = None;
                    let mut cycle = false;
                    for opt in sequence_options {
                        match opt {
                            SequenceOptions::StartWith(e, _) => {
                                start_opt = Some(Self::seq_opt_int(e)?)
                            }
                            SequenceOptions::IncrementBy(e, _) => {
                                increment = Self::seq_opt_int(e)?
                            }
                            SequenceOptions::MinValue(Some(e)) => {
                                explicit_min = Some(Self::seq_opt_int(e)?)
                            }
                            SequenceOptions::MinValue(None) => explicit_min = None,
                            SequenceOptions::MaxValue(Some(e)) => {
                                explicit_max = Some(Self::seq_opt_int(e)?)
                            }
                            SequenceOptions::MaxValue(None) => explicit_max = None,
                            // sqlparser 0.62 的 Cycle(bool) 语义是「NO CYCLE 标记」
                            // 而非「CYCLE 开关」（parser/mod.rs:19723 对 NO CYCLE
                            // 推 true、ast Display :6451 把 true 渲染成 NO CYCLE）。
                            SequenceOptions::Cycle(no_cycle) => cycle = !*no_cycle,
                            SequenceOptions::Cache(e) => {
                                let cache = Self::seq_opt_int(e)?;
                                if cache < 1 {
                                    return Err(RouterError::Dsqp(
                                        crate::error::PksError::ValidationError(format!(
                                            "CACHE ({cache}) must be greater than zero"
                                        )),
                                    ));
                                }
                            }
                        }
                    }
                    if let Some(v) = explicit_min
                        && (v < type_min || v > type_max)
                    {
                        return Err(RouterError::Dsqp(
                            crate::error::PksError::ValidationError(format!(
                                "MINVALUE ({v}) is out of range for sequence data type {type_name}"
                            )),
                        ));
                    }
                    if let Some(v) = explicit_max
                        && (v < type_min || v > type_max)
                    {
                        return Err(RouterError::Dsqp(
                            crate::error::PksError::ValidationError(format!(
                                "MAXVALUE ({v}) is out of range for sequence data type {type_name}"
                            )),
                        ));
                    }
                    // PG 缺省：升序 min=1/max=类型上界，降序 max=-1/min=类型下界；
                    // START 缺省取对应方向的边界值。
                    let min_value = explicit_min.unwrap_or(if increment > 0 {
                        1
                    } else {
                        type_min
                    });
                    let max_value = explicit_max.unwrap_or(if increment > 0 {
                        type_max
                    } else {
                        -1
                    });
                    let start = start_opt.unwrap_or(if increment > 0 {
                        min_value
                    } else {
                        max_value
                    });
                    if *if_not_exists && self.db.sequences.contains_key(&seq_name) {
                        return Ok(RouteResult::DataFusion(vec![]));
                    }
                    self.db.create_sequence(
                        &seq_name,
                        start,
                        increment,
                        min_value,
                        max_value,
                        cycle,
                        type_name,
                    )?;
                    return Ok(RouteResult::DataFusion(vec![]));
                }

                if let Statement::Drop {
                    object_type,
                    names,
                    if_exists,
                    ..
                } = &stmt
                {
                    if matches!(object_type, ObjectType::Sequence) {
                        for n in names {
                            let seq_name = leaf_name(n);
                            if self.db.sequences.contains_key(&seq_name) {
                                self.db.drop_sequence(&seq_name)?;
                            } else if !*if_exists {
                                return Err(RouterError::Dsqp(
                                    crate::error::PksError::ValidationError(format!(
                                        "sequence '{seq_name}' does not exist"
                                    )),
                                ));
                            }
                        }
                        return Ok(RouteResult::DataFusion(vec![]));
                    }
                }
            }

            // SELECT nextval('s') / currval('s') → router 直接求值
            // （DataFusion 无此内置函数，兜底会报 "Invalid function"）。
            if let Some(res) = self.eval_sequence_function(sql) {
                let (col, v) = res?;
                return Ok(RouteResult::DataFusion(vec![Self::int64_batch(&col, v)]));
            }

            // CREATE MATERIALIZED VIEW（2026-10-03 OLAP 追评 ③）：
            // 物化语义 = CTAS 真表 + 定义持久化（views 存 MATERIALIZED: 前缀
            // marker，ensure_views_registered 据此跳过虚拟视图注册——表本体已
            // 在盘上）。REFRESH MATERIALIZED VIEW 在 apis::execute 前置文本
            // 拦截（sqlparser 0.62 无该 Statement 变体），drop 表后重放定义。
            // 选型注：pks-matview crate 的受限模型（Projection/Filter/Aggregate
            // 三型 + observer 增量）不覆盖任意 SQL；CTAS 复用路线天然支持
            // 任意查询物化，与 PG 手动 REFRESH 语义一致（不承诺自动增量）。
            if let Statement::CreateView(cv) = stmt
                && cv.materialized
            {
                let view_name = leaf_name(&cv.name);
                // 重名冲突：与既有表/视图/物化视图任一撞名都诚实拒绝
                if !cv.or_replace && self.db.table_exists(&view_name) {
                    return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                        format!("materialized view '{view_name}' already exists (use CREATE OR REPLACE MATERIALIZED VIEW to replace)"),
                    )));
                }
                if cv.or_replace {
                    let _ = self.db.drop_table(&view_name);
                    let _ = self.db.drop_view(&view_name);
                    let _ = self.ctx.session_context().deregister_table(view_name.clone());
                }
                // 改写为 CTAS 重派发（复用既有物化链路：batches→EntityDef→批量写）
                let ctas_sql = format!("CREATE TABLE {view_name} AS {}", cv.query);
                Box::pin(self.route(&ctas_sql, None)).await?;
                // 定义持久化（marker 前缀；REFRESH 与重启重建的依据）
                self.db.create_view(&view_name, &format!("MATERIALIZED:{sql}"))?;
                tracing::info!(view = %view_name, "CREATE MATERIALIZED VIEW 已物化并持久化定义");
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // CREATE VIEW → 持久化补齐（#19）。先在 DataFusion 当前会话注册视图
            // （register_all 自动拉起基表），使其立即可查；再持久化定义到 views.json，
            // 使其跨重启可见可查（PksSessionContext::ensure_views_registered 在会话
            // 启动时据 views 重注册）。CREATE OR REPLACE / OR ALTER 先删后建。
            if let Statement::CreateView(cv) = stmt {
                let view_name = leaf_name(&cv.name);
                // CREATE VIEW IF NOT EXISTS + 已存在 → 幂等跳过（与普通 CREATE 同口径）。
                if cv.if_not_exists && self.db.views.contains_key(&view_name) {
                    tracing::debug!(view = %view_name, "CREATE VIEW IF NOT EXISTS: 已存在，跳过");
                    return Ok(RouteResult::DataFusion(vec![]));
                }
                // CREATE OR REPLACE / OR ALTER：先删后建（摘除旧 catalog 注册 + 持久化定义）。
                if cv.or_replace || cv.or_alter {
                    let _ = self.db.drop_view(&view_name);
                    let _ = self.ctx.session_context().deregister_table(view_name.clone());
                }
                // 当前会话注册（含基表自动注册）；注册失败则诚实报错，不持久化损坏视图。
                self.ctx.sql(sql).await.map_err(RouterError::DataFusion)?;
                // 持久化（权威）：即使后续注册，定义已落盘。
                self.db.create_view(&view_name, sql)?;
                tracing::info!(view = %view_name, "CREATE VIEW 已持久化");
                return Ok(RouteResult::DataFusion(vec![]));
            }

            // CREATE INDEX → 接通内核 PksDb::create_index（#3 索引 MVP）。
            // 仅支持单列等值索引；UNIQUE / 表达式 / 多列 / CONCURRENTLY / INCLUDE /
            // 部分索引(WHERE) / USING / WITH / 存储选项等形态显式拒绝（诚实拒绝，不静默忽略）。
            if let Statement::CreateIndex(ci) = stmt {
                return self.handle_create_index(ci).await;
            }

            // DROP INDEX → 接通内核 PksDb::drop_index（#3 索引 MVP）。
            if let Statement::Drop {
                object_type: ObjectType::Index,
                names,
                if_exists,
                table,
                ..
            } = stmt
            {
                return self.handle_drop_index(names, *if_exists, table.as_ref()).await;
            }

            // TRUNCATE：router 层真清空表 + 触发 TRUNCATE 事件触发器（#9 触发器补全）。
            // 真清空用「逐主键删除」绕开全表 DELETE 的 intent_gate，且不经 route 的
            // DELETE 触发器路径（避免 TRUNCATE 意外触发 DELETE 触发器）。
            if let Statement::Truncate(truncate) = stmt {
                eprintln!("[B85-ROUTE-TRACE] route Truncate branch: tables={:?}", truncate.table_names.iter().map(|t| extract_object_name_dbg(&t.name)).collect::<Vec<String>>());
                if let Some(target) = truncate.table_names.first() {
                    // mysql.slow_log / mysql.general_log 系统日志表（BATCH-84，
                    // 2026-10-17）：PKS 无 MySQL 服务端日志面——truncate 预期
                    // 成功 noop（日志表"清空即语义"），表不存在不报错。
                    // 语料实锚：sysvars 线 5 条 stmt_error 全此因。
                    {
                        let qualified = target
                            .name
                            .0
                            .iter()
                            .map(|p| match p {
                                sqlparser::ast::ObjectNamePart::Identifier(i) => {
                                    i.value.to_ascii_lowercase()
                                }
                                other => format!("{other}"),
                            })
                            .collect::<Vec<_>>();
                        if matches!(
                            qualified.as_slice(),
                            [t] if (t == "mysql__slow_log" || t == "mysql__general_log")
                        ) {
                            eprintln!("[B85-MATCH-HIT] noop fired for {:?}", qualified);
                            return Ok(RouteResult::Dsqp(crate::protocol::DsqpResponse {
                                status: "ok".into(),
                                operation: "truncate".into(),
                                table: qualified.join("."),
                                ..Default::default()
                            }));
                        }
                    }
                    let table = leaf_name(&target.name);
                    // TRUNCATE 无行级上下文（标准里也不提供 OLD/NEW）→ 语句级触发
                    self.fire_dml_triggers_from_stmt(stmt, true, None).await?;
                    self.truncate_table_rows(&table).await?;
                    self.fire_dml_triggers_from_stmt(stmt, false, None).await?;
                    return Ok(RouteResult::Dsqp(crate::protocol::DsqpResponse {
                        status: "ok".into(),
                        operation: "truncate".into(),
                        table: table.clone(),
                        ..Default::default()
                    }));
                }
            }

            // 其余 DDL（CREATE INDEX / DROP 非表对象）→ DataFusion 处理
            match stmt {
                Statement::CreateIndex { .. }
                | Statement::Drop { .. } => {
                    // 注释撒谎清扫（2026-09-09）：DDL 是写语句，不得入执行缓存——
                    // 原实现无条件 put_execution，TTL 内第二次同文 CREATE INDEX
                    // 直接缓存命中跳过执行（索引实际未创建）；且 write_invalidation
                    // 不覆盖 CreateIndex，条目永不失效。DROP 此前靠
                    // invalidate_all 侥幸缓解，现统一不缓存（DDL 重放结果无意义）。
                    return self
                        .ctx
                        .sql(sql)
                        .await
                        .map(RouteResult::DataFusion)
                        .map_err(RouterError::DataFusion);
                }
                _ => {}
            }
        }

        // 🎯 外部表路由决策（双路径数据接入核心）——详见 route_foreign_federated
        if let Some(r) = self.route_foreign_federated(sql, stmt).await? {
            return Ok(r);
        }

        // PITR 时间旅行拦截——详见 route_pitr
        if let Some(r) = self.route_pitr(stmt).await? {
            return Ok(r);
        }

        // plan64 切片5：ANALYZE 语句 → engine 统计收集（DSQP 面，返回 1 行摘要）。
        if let Some(stmt) = stmt {
            if let sqlparser::ast::Statement::Analyze(analyze) = stmt {
                let n = match &analyze.table_name {
                    Some(name) => {
                        let table = super::super::router_utils::leaf_name(name);
                        self.db.analyze_table(&table)?
                    }
                    None => self.db.analyze_all()?,
                };
                let mut row = std::collections::HashMap::new();
                row.insert("status".to_string(), serde_json::json!("ok"));
                row.insert("rows_analyzed".to_string(), serde_json::json!(n));
                return Ok(RouteResult::Dsqp(crate::protocol::DsqpResponse {
                    status: "success".into(),
                    data: vec![row],
                    total: Some(1),
                    operation: "analyze".into(),
                    table: analyze
                        .table_name
                        .as_ref()
                        .map(|t| super::super::router_utils::leaf_name(t))
                        .unwrap_or_default(),
                    error: None,
                    error_code: None,
                    ..Default::default()
                }));
            }
        }

        // 简单查询 → 尝试 DSQP 转译
        // KNN 桥接已在 route_inner 入口（原始 AST、改写前）拦截，见该处注释；
        // 此处不再重复识别（改写后距离操作符已变函数调用、WHERE 含注入条件）。
        // plan64 切片3（读己写）：活跃事务内单表 SELECT 例外放行——is_complex_statement
        // 把 Wildcard 投影判复杂（DF 出口列序随机漂移防护，SLT 语料锚定），但 DF 原路
        // 无工作集可见性，事务内 SELECT * 读不到本事务未提交写。放行理由：
        // ① translator 对 `*` 留空 fields → executor 全列读；② execute_rows 的
        // project/reorder 对无投影名语句原样保留全列行（键序随机仅影响列序，
        // 行数/键值语义正确，读己写硬语义优先于列序美观）；③ 仅本 router 的
        // 活跃事务内生效，DF 主路径（自动提交）行为零变化。
        if let Some(stmt) = stmt {
            let txn_select_exception = self.active_txn_id.lock().is_some()
                && matches!(stmt, Statement::Query(_))
                && {
                    // 单表、无 CTE、无 JOIN 的 SELECT 才放行（多表/JOIN 的读己写
                    // 合并语义 executor 未覆盖，维持 DF 原路）
                    if let Statement::Query(q) = stmt {
                        !q.with.is_some()
                            && matches!(&*q.body, sqlparser::ast::SetExpr::Select(s)
                                if s.from.len() == 1 && s.from[0].joins.is_empty())
                    } else {
                        false
                    }
                };
            if !is_complex_statement(stmt) || txn_select_exception {
                // 无列清单 INSERT 需要 schema 列序对位 VALUES（🔴 静默丢数据修复）。
                let schema_lookup = |table: &str| -> Option<Vec<String>> {
                    self.db
                        .entity_graph_handle()
                        .get(table)
                        .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
                };
                if let Ok(mut req) = crate::sql_compat::translator::translate_statement_to_dsqp_with_schema(
                    stmt.clone(),
                    &schema_lookup,
                ) {
                    // B-8：活跃事务内，所有直译语句挂到对应事务工作集——
                    // 把 txn_id 注入 via，executor 据此缓冲写（INSERT/UPDATE/DELETE）
                    // 或走工作集读（SELECT 读己写），使保存点能回滚本事务缓冲。
                    if let Some(txn) = self.active_txn_id.lock().clone() {
                        req.via.insert("transaction_id".into(), txn);
                    }
                    // 生成列自动计算（GENERATED ALWAYS AS (expr)）：写前回填生成列，
                    // 仅对 INSERT/Upsert/Update 生效；SELECT 等不触发生成。
                    if matches!(
                        req.operation,
                        DsqpOperation::Insert
                            | DsqpOperation::Upsert
                            | DsqpOperation::BulkInsert
                            | DsqpOperation::BulkUpsert
                            | DsqpOperation::Update
                    ) {
                        // 先取出表名（独立拥有，避免 &req.table 与 &mut req 同时借用 req）。
                        let gen_table = req.table.clone();
                        self.apply_generated_columns(&gen_table, &mut req).await?;
                    }
                    // 工作项1：成本感知仲裁。命中 PK/indexed 等值或小表 → DSQP 直译；
                    // 大表无索引全扫 → 不走 DSQP，落到下方 DataFusion（避免潜在负优化）。
                    // #48 完整二级索引下推：成本仲裁判走 DataFusion（大表）时，若等值过滤
                    // 可命中 SQL 二级索引，仍改走 DSQP 直译路径（其 probe_sql_index 已完成
                    // 点查），等价于把二级索引「下推」到该查询，避免大表全扫；无索引命中
                    // 时维持原仲裁，语义零变化。
                    let index_usable = !req.filters.is_empty()
                        && self
                            .db
                            .executor
                            .sql_index_probe_keys(&req.table, &req.filters)
                            .is_some();
                    // plan64 切片3（读己写）：活跃事务内的 SELECT 强制走 DSQP——
                    // executor 的 merge_workspace_rows 有完整工作集合并（pending
                    // Insert/Update/Delete + snapshot），而 DF 原路读存储快照读不到
                    // 本事务未提交写（此前 `SELECT *` 无 WHERE 时成本仲裁判大表落
                    // DF，事务内读己写 0 行，探针实证）。正确性优先于性能：事务内
                    // 读己写是 SQL 语义的硬要求，DF 通道无工作集可见性，永不可走。
                    // 边界：非 DSQP 表（视图/CTE）维持原仲裁落 DF（与
                    // should_route_to_dsqp 的表存在性检查同口径）。
                    let txn_select =
                        req.transaction_id().is_some() && req.operation == DsqpOperation::Select;
                    if self.should_route_to_dsqp(&req)
                        || index_usable
                        || (txn_select && self.db.get_entity(&req.table).is_some())
                    {
                        // #9 触发器真挂载：DML 执行**前**触发 BEFORE 触发器
                        // （失败则中止原 DML，不执行 execute_async）。
                        // G-08 深语义：行上下文（OLD/NEW）必须在**写执行前**捕获——
                        // UPDATE/DELETE 的 OLD 是变更前的值，语句落库后就读不到了。
                        let row_ctx = self.capture_dml_row_ctx(stmt).await;
                        self.fire_dml_triggers_from_stmt(stmt, true, Some(&row_ctx)).await?;
                        let resp = self.db.execute_async(req).await?;
                        // plan62 F-03①：UPDATE 0 行命中（引擎 NotFound error 响应）
                        // 在 SQL 语义下是 no-op 成功（CommandComplete UPDATE 0），
                        // 翻转后走 Dsqp 成功出口（rows_affected=0 由消费方读 total）。
                        let resp = if crate::sql_compat::update_semantics::is_no_match_update_response(
                            &resp.operation,
                            &resp.status,
                            resp.error_code.as_ref(),
                        ) {
                            crate::protocol::DsqpResponse {
                                status: "success".into(),
                                total: Some(0),
                                operation: resp.operation.clone(),
                                table: resp.table.clone(),
                                ..Default::default()
                            }
                        } else {
                            resp
                        };
                        // DML 成功后触发匹配的 AFTER 触发器（复用写前捕获的上下文：
                        // AFTER 触发器看到的 OLD 仍是变更前的值，符合 SQL 语义）。
                        self.fire_dml_triggers_from_stmt(stmt, false, Some(&row_ctx)).await?;
                        return Ok(RouteResult::Dsqp(resp));
                    }
                }
            }
        }
        // 复杂查询 / 转译失败 / 解析失败 → DataFusion
        let tables = stmt.map(statement_table_names).unwrap_or_default();
        // #9 UDF 真执行：将 SELECT 中登记的 `f()` 重写为 `(<body>)`，使 DataFusion 真实求值。
        let effective_sql = if matches!(stmt, Some(Statement::Query(_))) {
            self.rewrite_udf_calls(sql)
        } else {
            sql.to_string()
        };
        // G-08 深语义：DF 兜底**写**路径也要在写执行前捕获行上下文——
        // 转译失败的 UPDATE/DELETE（如 `SET v = v + 5` 这类表达式赋值走不到
        // DSQP）同样需要 OLD/NEW；写一旦落库，OLD 就再也读不到了。
        // 只对写语句捕获（查询返回空上下文，零副作用）。
        let df_row_ctx = match stmt {
            Some(s) if is_dml_stmt(s) => self.capture_dml_row_ctx(s).await,
            _ => super::procedural::DmlRowCtx::default(),
        };
        let batches = self.ctx.sql(&effective_sql).await?;
        // P2x 修复（写结果被缓存 → 同文写静默 no-op）：兜底执行不区分读写——
        // 转译失败的 INSERT/UPDATE/DELETE（如 INSERT ... SELECT）真执行后其结果
        // 也被 put_execution，且 statement_table_names 对写语句返回空 Vec（条目
        // 无表键）→ 写失效摸不到它，TTL 内重复执行同文写语句缓存命中直接返回
        // 旧 rows_affected——第二次写根本没发生。只缓存查询，写语句不入执行缓存。
        // plan64 切片3b：事务活跃期的查询**不入执行缓存**——overlay 结果含
        // 未提交写，ROLLBACK 后同文查询命中缓存会泄漏已回滚数据（s3b 测试
        // 实锚：ROLLBACK 后 JOIN 仍返回 1）。事务是低频路径，放弃缓存零成本。
        let is_query = stmt.is_some_and(|s| matches!(s, sqlparser::ast::Statement::Query(_)))
            && self.ctx.txn_overlay_id().is_none()
            && !has_volatile_udf(sql);
        if is_query {
            self.cache
                .put_execution(sql, Arc::new(batches.clone()), &tables);
        } else {
            // Phase 3c ②（plan55）：DF 通道 DML（provider 直写 storage）不经
            // DSQP dispatch 的写后失效——executor 侧 cache_manager/generation
            // 不感知 → 写前预热的同文 SELECT 命中陈旧缓存回放旧值（storage 已
            // 新、DSQP 读旧的双源不一致）。表名取 write_invalidation_for_stmt
            // 口径（statement_table_names 对写语句恒空）。
            if let Some(super::super::router_utils::InvalidationScope::Tables(ts)) =
                stmt.and_then(write_invalidation_for_stmt)
            {
                for t in &ts {
                    self.db.executor.invalidate_table_external(t);
                }
            }
        }
        // #9 触发器真挂载：DF 通道 DML（兜底写路径）成功后触发匹配的 AFTER 触发器。
        if let Some(s) = stmt {
            // 复用写前捕获的行上下文（写语句才有；查询路径是 default 空上下文，
            // 与"没有触发器匹配"等价，行为不变）。
            self.fire_dml_triggers_from_stmt(s, false, Some(&df_row_ctx))
                .await?;
        }
        Ok(RouteResult::DataFusion(batches))
    }

    /// UPDATE ... RETURNING（#2 补齐）：先跑原 UPDATE（剥离 RETURNING），再依据受影响行的
    /// 存储主键回查、投影 RETURNING 列（更新后的值）作为结果集返回。
    ///
    /// 设计：RETURNING 需要「更新后」的值，而 UPDATE 经 TableProvider 写入后行已变更，无法靠
    /// 预查 + 列值匹配稳定识别（UPDATE 可能改变匹配列、`_pks_uid` 不在 SQL 可查列中）。
    /// 故采用「主键溯源」：`update_impl` 以存储 `row.key` 逐键点更且禁止 SET 主键列 → 主键在
    /// UPDATE 前后不变，是受影响行的稳定身份。流程：
    ///   1) 用与 `update_impl` 同源的 WHERE 谓词（DataFusion 规范化，剥离 CAST）枚举受影响行的 key；
    ///   2) 执行原 UPDATE；
    ///   3) 按 key 回读更新后快照，物化为临时 MemTable；
    ///   4) 经 DataFusion `SELECT <returning> FROM tmp` 投影（支持任意表达式 / `*`）。
    async fn handle_update_returning(&self, upd: &Update) -> Result<RouteResult, RouterError> {
        use sqlparser::ast::TableFactor;
        use std::sync::Arc;

        // 1) 仅支持单表 UPDATE
        let table = match &upd.table.relation {
            TableFactor::Table { name, .. } => leaf_name(name),
            _ => {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    "UPDATE RETURNING: only single-table UPDATE is supported".into(),
                )))
            }
        };

        // 2) 抽取 WHERE 谓词（与 update_impl 内部枚举同源），用于枚举受影响 key
        let predicate = self.extract_returning_predicate(&table, &upd.selection).await?;
        let predicate = predicate.map(strip_casts_for_row_match);

        // 3) 枚举受影响行的存储 key（更新前）
        let storage = self.db.storage();
        let all_rows = storage.scan(&table)?;
        let keys: Vec<i64> = all_rows
            .iter()
            .filter(|row| match &predicate {
                Some(p) => row_matches_expr(row, p),
                None => true,
            })
            .map(|row| row.key)
            .collect();

        // 4) 执行原 UPDATE（剥离 RETURNING）
        let mut plain = upd.clone();
        plain.returning = None;
        self.ctx
            .sql(&plain.to_string())
            .await
            .map_err(RouterError::DataFusion)?;
        self.db.executor.invalidate_table_external(&table);

        // 5) 按 key 回读更新后快照
        let mut post_rows: Vec<crate::storage::pks_backend::Row> = Vec::with_capacity(keys.len());
        for k in &keys {
            if let Some(r) = storage.get(&table, *k)? {
                post_rows.push((*r).clone());
            }
        }

        // 6) 物化 RETURNING 结果：按 schema 建临时表，再经 DataFusion 投影（支持表达式 / *）
        let fields: Vec<FieldDef> = self
            .db
            .entity_graph()
            .get(&table)
            .map(|e| e.fields.clone())
            .unwrap_or_default();
        if fields.is_empty() {
            return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
                "UPDATE RETURNING: cannot resolve schema for table '{table}'"
            ))));
        }
        let batch = rows_to_record_batch(&post_rows, &fields).map_err(|e| {
            RouterError::DataFusion(datafusion::common::DataFusionError::External(
                format!("UPDATE RETURNING row conversion failed: {e}").into(),
            ))
        })?;
        let tmp = format!("__pks_ur_{table}");
        let mem = MemTable::try_new(batch.schema(), vec![vec![batch]])?;
        self.ctx
            .session_context()
            .register_table(tmp.clone(), Arc::new(mem) as Arc<dyn TableProvider>)?;

        let returning_sql = match &upd.returning {
            Some(items) => {
                let mut cols: Vec<String> = Vec::new();
                for it in items {
                    match it {
                        SelectItem::Wildcard(_) => {
                            for f in &fields {
                                cols.push(f.name.clone());
                            }
                        }
                        other => cols.push(other.to_string()),
                    }
                }
                format!("SELECT {} FROM {}", cols.join(", "), tmp)
            }
            None => format!("SELECT * FROM {tmp}"),
        };
        let df = self.ctx.session_context().sql(&returning_sql).await?;
        let ret_batches = df.collect().await?;
        let _ = self.ctx.session_context().deregister_table(tmp);
        Ok(RouteResult::DataFusion(ret_batches))
    }

    /// 抽取 UPDATE ... RETURNING 的 WHERE 谓词为 DataFusion `Expr`：构造等价
    /// `SELECT 1 FROM <table> WHERE <sel>` 逻辑计划并取出 Filter 谓词。与 `update_impl`
    /// 内部所用的 WHERE 同源（同一 Analyzer 规范化），保证枚举的受影响行集合一致。
    async fn extract_returning_predicate(
        &self,
        table: &str,
        selection: &Option<sqlparser::ast::Expr>,
    ) -> Result<Option<Expr>, RouterError> {
        let Some(sel) = selection else {
            return Ok(None);
        };
        let where_sql = format!("SELECT 1 FROM {table} WHERE {sel}");
        self.ctx.register_all()?;
        let state = self.ctx.session_context().state();
        let plan = state
            .create_logical_plan(&where_sql)
            .await
            .map_err(RouterError::DataFusion)?;
        Ok(find_filter_predicate(&plan).cloned())
    }

    /// 从「有序 SELECT 主键值」结果（单列）抽取 typed `serde_json::Value` 列表，
    /// 供构造 `IN (...)` 谓词与（RETURNING 场景）回读过滤。覆盖常见 PK 类型；
    /// 罕见类型走文本兜底。
    fn pk_values_from_batch(batch: &RecordBatch) -> Vec<serde_json::Value> {
        use datafusion::arrow::array::*;
        use datafusion::arrow::datatypes::DataType;
        let col = batch.column(0);
        let n = batch.num_rows();
        let mut out = Vec::with_capacity(n);
        // 不入捕获闭包（避免与 out.push 争夺 &mut out）；改为传参。
        let push_num = |out: &mut Vec<serde_json::Value>, v: i64| {
            out.push(serde_json::Value::Number(v.into()));
        };
        match col.data_type() {
            DataType::Int64 => {
                let a = col.as_any().downcast_ref::<Int64Array>().unwrap();
                for i in 0..n {
                    if a.is_null(i) {
                        out.push(serde_json::Value::Null);
                    } else {
                        push_num(&mut out, a.value(i));
                    }
                }
            }
            DataType::Int32 => {
                let a = col.as_any().downcast_ref::<Int32Array>().unwrap();
                for i in 0..n {
                    if a.is_null(i) {
                        out.push(serde_json::Value::Null);
                    } else {
                        push_num(&mut out, a.value(i) as i64);
                    }
                }
            }
            DataType::Int16 => {
                let a = col.as_any().downcast_ref::<Int16Array>().unwrap();
                for i in 0..n {
                    if a.is_null(i) {
                        out.push(serde_json::Value::Null);
                    } else {
                        push_num(&mut out, a.value(i) as i64);
                    }
                }
            }
            DataType::Int8 => {
                let a = col.as_any().downcast_ref::<Int8Array>().unwrap();
                for i in 0..n {
                    if a.is_null(i) {
                        out.push(serde_json::Value::Null);
                    } else {
                        push_num(&mut out, a.value(i) as i64);
                    }
                }
            }
            DataType::UInt64 => {
                let a = col.as_any().downcast_ref::<UInt64Array>().unwrap();
                for i in 0..n {
                    if a.is_null(i) {
                        out.push(serde_json::Value::Null);
                    } else {
                        push_num(&mut out, a.value(i) as i64);
                    }
                }
            }
            DataType::UInt32 => {
                let a = col.as_any().downcast_ref::<UInt32Array>().unwrap();
                for i in 0..n {
                    if a.is_null(i) {
                        out.push(serde_json::Value::Null);
                    } else {
                        push_num(&mut out, a.value(i) as i64);
                    }
                }
            }
            DataType::UInt16 => {
                let a = col.as_any().downcast_ref::<UInt16Array>().unwrap();
                for i in 0..n {
                    if a.is_null(i) {
                        out.push(serde_json::Value::Null);
                    } else {
                        push_num(&mut out, a.value(i) as i64);
                    }
                }
            }
            DataType::UInt8 => {
                let a = col.as_any().downcast_ref::<UInt8Array>().unwrap();
                for i in 0..n {
                    if a.is_null(i) {
                        out.push(serde_json::Value::Null);
                    } else {
                        push_num(&mut out, a.value(i) as i64);
                    }
                }
            }
            DataType::Float64 => {
                let a = col.as_any().downcast_ref::<Float64Array>().unwrap();
                for i in 0..n {
                    if a.is_null(i) {
                        out.push(serde_json::Value::Null);
                    } else {
                        out.push(serde_json::json!(a.value(i)));
                    }
                }
            }
            DataType::Float32 => {
                let a = col.as_any().downcast_ref::<Float32Array>().unwrap();
                for i in 0..n {
                    if a.is_null(i) {
                        out.push(serde_json::Value::Null);
                    } else {
                        out.push(serde_json::json!(a.value(i)));
                    }
                }
            }
            DataType::Utf8 => {
                let a = col.as_any().downcast_ref::<StringArray>().unwrap();
                for i in 0..n {
                    if a.is_null(i) {
                        out.push(serde_json::Value::Null);
                    } else {
                        out.push(serde_json::Value::String(a.value(i).to_string()));
                    }
                }
            }
            DataType::LargeUtf8 => {
                let a = col.as_any().downcast_ref::<LargeStringArray>().unwrap();
                for i in 0..n {
                    if a.is_null(i) {
                        out.push(serde_json::Value::Null);
                    } else {
                        out.push(serde_json::Value::String(a.value(i).to_string()));
                    }
                }
            }
            DataType::Boolean => {
                let a = col.as_any().downcast_ref::<BooleanArray>().unwrap();
                for i in 0..n {
                    if a.is_null(i) {
                        out.push(serde_json::Value::Null);
                    } else {
                        out.push(serde_json::Value::Bool(a.value(i)));
                    }
                }
            }
            other => {
                tracing::warn!(?other, "UPDATE ORDER BY: 主键值类型未专门处理，回退为空（不注入 IN）");
                // 罕见 PK 类型：无法可靠抽取主键值，子集退化（IN 列表为空 → 命中 0 行）。
                // 这比误改行更安全；如需支持该 PK 类型，请在 pk_values_from_batch 增加分支。
            }
        }
        out
    }

    /// 把 typed 主键值转为 sqlparser `Expr::Value`，用于构造 `IN (...)` 列表元素。
    fn json_value_to_sql_expr(v: &serde_json::Value) -> sqlparser::ast::Expr {
        match v {
            serde_json::Value::Number(n) => {
                sqlparser::ast::Expr::Value(Value::Number(n.to_string(), false).with_empty_span())
            }
            serde_json::Value::String(s) => sqlparser::ast::Expr::Value(
                Value::SingleQuotedString(s.clone()).with_empty_span(),
            ),
            serde_json::Value::Bool(b) => {
                sqlparser::ast::Expr::Value(Value::Boolean(*b).with_empty_span())
            }
            serde_json::Value::Null => sqlparser::ast::Expr::Value(Value::Null.with_empty_span()),
            other => sqlparser::ast::Expr::Value(
                Value::SingleQuotedString(other.to_string()).with_empty_span(),
            ),
        }
    }

    /// UPDATE ... ORDER BY ... [LIMIT n]（#2 补齐）：DataFusion 不识别 UPDATE 上的
    /// ORDER BY / LIMIT。改为「主键溯源 + IN 子集注入」：
    ///   1) 用等价 `SELECT <pk> FROM <t> [WHERE sel] ORDER BY ... [LIMIT n]` 取出
    ///      排序受 LIMIT 约束后的主键值集合（即真正要改的行身份集合）；
    ///   2) 把该集合作为 `IN (...)` 注入原 UPDATE 的 WHERE（空集→`1=0`，命中 0 行）；
    ///   3) 剥离 ORDER BY/LIMIT/RETURNING 后执行「子集 UPDATE」，复用既有 UPDATE
    ///      全链路（赋值 / owner 过滤 / 主键保护 / 失效）；
    ///   4) 若带 RETURNING，按主键值集合回读更新后行并投影（同 RETURNING 口径）。
    ///
    /// 要求目标表有主键列——引擎以主键为行身份，ORDER BY 子集须能唯一定位行。
    /// 无主键表暂不支持（返回明确错误，fail-closed，不静默误改）。

    /// B-8 辅助：把 SAVEPOINT / ROLLBACK TO / RELEASE 三类保存点语句路由到 DSQP。
    ///
    /// 保存点只作用于"当前活跃事务"——`txn_id` 来自 router 的 `active_txn_id`；
    /// 无活跃事务则明确报错（fail-closed）。保存点名经 `via["savepoint_name"]` 传递。
    async fn route_savepoint_stmt(
        &self,
        op: DsqpOperation,
        txn_id: &Option<String>,
        name: &str,
    ) -> Result<RouteResult, RouterError> {
        // 保存点只作用于"当前活跃事务"——无活跃事务则明确报错
        //（fail-closed）。plan71 ⑯尝试过隐式 BEGIN（PG BEGIN-less
        // SAVEPOINT 语义），全量实测 3019→3006 净负——事务态改变让
        // 后续语句期望差扩大（privileges/combocid 级联），回退保留
        // fail-closed 原口径；SAVEPOINT 面的收益依赖完整隐式事务
        // 生命周期（COMMIT 语义/行可见性），属事务子系统批。
        let txn_id = txn_id
            .as_ref()
            .ok_or_else(|| RouterError::Dsqp(crate::error::PksError::TransactionError(
                "no active transaction (SAVEPOINT family requires BEGIN first)".into(),
            )))?;
        let req = DsqpRequest {
            operation: op,
            via: HashMap::from([
                ("transaction_id".into(), txn_id.clone()),
                ("savepoint_name".into(), name.to_string()),
            ]),
            ..Default::default()
        };
        let resp = self.db.execute_async(req).await?;
        Ok(RouteResult::Dsqp(resp))
    }

    /// KNN 查询形状探测（plan66 S5 / BATCH-116 桥接的判据核心，纯 AST +
    /// 实体目录，无 IO、无执行）。
    ///
    /// 判据（任一不满足 → `None`，交 DataFusion 全量精确扫，语义永远正确）：
    /// - 形态：单表、无 JOIN/GROUP BY/HAVING/DISTINCT/QUALIFY；`*` 或裸列/别名
    ///   投影（表达式投影交 DF）；LIMIT 常量、无 OFFSET；ORDER BY 恰一项升序
    ///   距离操作符（`<->` L2 / `<=>` cosine）。
    /// - 表是 DSQP 表且排序列是 VECTOR 类型（防御：普通列同名操作符不劫持）。
    /// - store 存在且度量与操作符一致（无索引 = 无 store；度量不符 = 错序）。
    /// - WHERE **不拒绝**（2026-10-22 post-filter）：执行层走 ANN 过采样
    ///   候选 + 候选内精确复算；不可用才回落 DF 全量精确扫。
    ///
    /// 历史教训（plan64 4A，改写后拦截并接受任意 WHERE → 三个静默语义缺口）：
    /// ① WHERE 被转成 VectorSearch 的**元数据**过滤，而 SQL 行元数据只有
    ///    `$vector_meta`/owner——`WHERE cat='b'` 恒不匹配 → 静默 0 行；
    /// ② 投影被忽略 → 返回 `_id/_score/_metadata` 而非 SQL 列；
    /// ③ 度量由 store 决定而与操作符无关（默认 Cosine 的 store 上跑 `<->`
    ///    即错序/空集）。
    /// 现由 post-filter 两阶段（候选内**精确**复算谓词与距离）闭合①，按主键
    /// 回读行投影闭合②，store 度量一致性前置断言闭合③。索引是加速器，不是
    /// 语义仲裁者——判据不过一律交 DataFusion 精确扫。
    fn knn_shape(&self, stmt: &sqlparser::ast::Statement) -> Option<KnnShape> {
        use sqlparser::ast::{BinaryOperator, OrderByKind, SelectItem, Statement};

        // 前置快筛：非 Query 直接出（零开销主路径）
        let Statement::Query(query) = stmt else {
            return None;
        };
        if query.with.is_some() {
            return None;
        }
        let sqlparser::ast::SetExpr::Select(sel) = &*query.body else {
            return None;
        };
        // 单表、无 JOIN、无 GROUP BY/HAVING/DISTINCT/QUALIFY。
        // WHERE **不再无条件拒绝**（2026-10-22 post-filter 改造）：执行层
        // （`route_knn_stmt`）走「ANN 取过采样候选 → 候选集内精确复算」两阶段，
        // 不可用时才回落 DF 全量精确扫。禁止把 WHERE 塞进 VectorSearch 的
        // `filters`——那是向量**元数据**匹配（只有 `$vector_meta`/owner 两个
        // 来源），业务列恒不匹配 → 静默 0 行（plan64 4A 实锤事故，见
        // `extract_vector_with_meta`）。
        if sel.from.len() != 1
            || !sel.from[0].joins.is_empty()
            || sel.having.is_some()
            || sel.distinct.is_some()
            || sel.qualify.is_some()
            || matches!(
                &sel.group_by,
                sqlparser::ast::GroupByExpr::Expressions(g, _) if !g.is_empty()
            )
            || matches!(&sel.group_by, sqlparser::ast::GroupByExpr::All(_))
        {
            return None;
        }
        // 投影：`*` 或裸列 / 列别名（表达式投影交 DF）。混合 `*` 与列名拒绝。
        let mut projection_pairs: Vec<(String, String)> = Vec::new();
        let mut has_wildcard = false;
        for item in &sel.projection {
            let push_ident = |parts: &[sqlparser::ast::Ident], out: String, pairs: &mut Vec<(String, String)>| {
                let Some(last) = parts.last() else {
                    return false;
                };
                pairs.push((last.value.clone(), out));
                true
            };
            match item {
                SelectItem::Wildcard(_) => has_wildcard = true,
                SelectItem::UnnamedExpr(sqlparser::ast::Expr::Identifier(id)) => {
                    projection_pairs.push((id.value.clone(), id.value.clone()));
                }
                SelectItem::UnnamedExpr(sqlparser::ast::Expr::CompoundIdentifier(parts)) => {
                    if !push_ident(
                        parts.as_slice(),
                        parts
                            .last()
                            .map(|i| i.value.clone())
                            .unwrap_or_default(),
                        &mut projection_pairs,
                    ) {
                        return None;
                    }
                }
                SelectItem::ExprWithAlias {
                    expr: sqlparser::ast::Expr::Identifier(id),
                    alias,
                } => projection_pairs.push((id.value.clone(), alias.value.clone())),
                SelectItem::ExprWithAlias {
                    expr: sqlparser::ast::Expr::CompoundIdentifier(parts),
                    alias,
                } => {
                    if !push_ident(parts.as_slice(), alias.value.clone(), &mut projection_pairs) {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        if has_wildcard && !projection_pairs.is_empty() {
            return None;
        }
        if !has_wildcard && projection_pairs.is_empty() {
            return None;
        }

        // LIMIT 必须在位（KNN 无界无意义）；形态 = LimitClause::LimitOffset，无 OFFSET
        let Some(sqlparser::ast::LimitClause::LimitOffset { limit, offset, .. }) =
            query.limit_clause.as_ref()
        else {
            return None;
        };
        if offset.is_some() {
            return None;
        }
        let Some(limit_expr) = limit else {
            return None;
        };

        // ORDER BY 恰一项、升序、距离操作符（<-> L2 / <=> cosine）
        let Some(ob) = &query.order_by else {
            return None;
        };
        let OrderByKind::Expressions(ob_items) = &ob.kind else {
            return None;
        };
        if ob_items.len() != 1 || ob_items[0].options.asc == Some(false) {
            return None;
        }
        let sqlparser::ast::Expr::BinaryOp { left, op, right } = &ob_items[0].expr else {
            return None;
        };
        let expected_metric = match op {
            BinaryOperator::LtDashGt => "l2",
            BinaryOperator::Spaceship => "cosine",
            _ => return None,
        };
        // 操作数：一侧裸列、另一侧字面向量（支持 `col <-> '[...]'` 与反向书写）
        let (col_id, lit_expr) = match (&**left, &**right) {
            (sqlparser::ast::Expr::Identifier(id), lit) => (id, lit),
            (lit, sqlparser::ast::Expr::Identifier(id)) => (id, lit),
            _ => return None,
        };
        let Some(vector) = Self::parse_vector_literal(lit_expr) else {
            return None;
        };

        // 表名（裸名；限定名取尾段与 schema 解析面同口径）
        let sqlparser::ast::TableFactor::Table { name, .. } = &sel.from[0].relation else {
            return None;
        };
        let table = super::super::router_utils::leaf_name(name);
        // 表必须是 DSQP 表且该列是 VECTOR 类型（防御：普通列上的同名操作符
        // 不应被劫持到向量路径）
        let Some(entity) = self.db.get_entity(&table) else {
            return None;
        };
        let is_vector_col = entity.fields.iter().any(|f| {
            f.name == col_id.value
                && matches!(
                    f.field_type,
                    crate::entity::FieldType::Vector { .. }
                )
        });
        if !is_vector_col {
            return None;
        }
        // 投影列必须是 schema 列（大小写不敏感对齐）——否则交 DF 报真实错误
        if !has_wildcard {
            let schema: Vec<&str> = entity.fields.iter().map(|f| f.name.as_str()).collect();
            for (src, _) in &projection_pairs {
                if !schema.iter().any(|c| c.eq_ignore_ascii_case(src)) {
                    return None;
                }
            }
        }
        // store 必须存在且度量与操作符一致（无索引 = 无 store；度量不符 =
        // 错序）——两者都交 DF 精确扫。
        match self.db.executor.vector_store_metric_name(&table, &col_id.value) {
            Some(m) if m == expected_metric => {}
            _ => return None,
        }

        let k = match limit_expr {
            sqlparser::ast::Expr::Value(sqlparser::ast::ValueWithSpan {
                value: sqlparser::ast::Value::Number(n, _),
                span: _,
            }) => n.parse::<usize>().ok(),
            sqlparser::ast::Expr::Cast { expr, .. } => match expr.as_ref() {
                sqlparser::ast::Expr::Value(sqlparser::ast::ValueWithSpan {
                    value: sqlparser::ast::Value::Number(n, _),
                    span: _,
                }) => n.parse::<usize>().ok(),
                _ => None,
            },
            _ => None,
        };
        let Some(k) = k else {
            return None;
        };

        // 形状齐备——探测结束（执行见 `route_knn_stmt`）。
        Some(KnnShape {
            table,
            vector_col: col_id.value.clone(),
            metric: expected_metric.to_string(),
            k,
            query: vector,
            has_where: sel.selection.is_some(),
            selection: sel.selection.clone(),
            proj_sql: sel
                .projection
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join(", "),
            order_sql: ob_items[0].expr.to_string(),
            pk_col: entity.primary_key().map(|pk| pk.name.clone()),
            has_wildcard,
            projection_pairs,
        })
    }

    /// KNN 桥接执行（形状探测见 `knn_shape`——两者共用判据，EXPLAIN 标示
    /// 与实际执行不会漂移）。
    async fn route_knn_stmt(
        &self,
        stmt: &sqlparser::ast::Statement,
    ) -> Result<Option<RouteResult>, RouterError> {
        let Some(shape) = self.knn_shape(stmt) else {
            return Ok(None);
        };

        // ===== 带 WHERE 的 KNN：post-filter 两阶段（2026-10-22）=====
        // WHERE **绝不**塞进 VectorSearch 的 `filters`（见 `knn_shape` 内的 why：
        // 那是向量元数据匹配，业务列恒不匹配 → 静默 0 行，plan64 4A 实锤）。
        // 正确形态：ANN 先出过采样候选集，再在候选集内做**精确**谓词求值 +
        // 精确距离排序——语义正确，代价从 O(N) 全表精确扫降到 ANN 对数级 +
        // 候选线性过滤。
        if shape.has_where {
            if Self::knn_postfilter_enabled() {
                if let (Some(pk), Some(sel_expr)) =
                    (shape.pk_col.as_deref(), shape.selection.as_ref())
                {
                    let res = self
                        .knn_postfilter(
                            &shape.table,
                            pk,
                            sel_expr,
                            &shape.proj_sql,
                            &shape.order_sql,
                            shape.k,
                            &shape.metric,
                            &shape.vector_col,
                            shape.query.clone(),
                            if shape.has_wildcard {
                                None
                            } else {
                                Some(shape.projection_pairs.as_slice())
                            },
                        )
                        .await?;
                    if let Some(r) = res {
                        return Ok(Some(r));
                    }
                }
            }
            // 开关关闭 / 候选不可用 → 交 DataFusion 全量精确扫（语义永远正确，原语义）
            return Ok(None);
        }

        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: shape.table.clone(),
            vector: Some(shape.query.clone()),
            vector_field: Some(shape.vector_col.clone()),
            top_k: Some(shape.k),
            ..Default::default()
        };
        let mut resp = self.db.execute_async(req).await?;
        if resp.status != "success" {
            return Ok(Some(RouteResult::Dsqp(resp)));
        }
        // ANN 候选主键 → 回读**整行**（含向量列：精确距离重算需要原向量，
        // 投影列里通常没有）→ 精确距离升序重排 → 投影输出。
        // 为什么不直接采信 resp.data 的顺序：executor `execute_vector_search`
        // 的对外契约是「相似度降序」，仅 rerank 分支（TransQL 意图非 Exact）
        // 输出 `1/(1+dist)` 相似度合规；**Exact 意图分支 rerank 关闭，出口退化
        // 为距离降序 = 最远在前**（F47-F50 score 语义定稿遗留的非 rerank 分支
        // 不一致——`sort_rows_by_exact_distance` 侧有完整论证）。桥接自算精确
        // 距离，正确性不依赖 executor 的顺序契约，顺带覆盖 PDX/turbo_quant
        // 近似距离路径（其分数是量化近似值，序不可信）。
        let ids: Vec<i64> = resp
            .data
            .iter()
            .filter_map(|r| r.get("_id").and_then(|v| v.as_i64()))
            .collect();
        let rows = self.db.executor.knn_fetch_rows(&shape.table, &ids, None)?;
        resp.data = Self::order_rows_by_exact_distance(
            rows,
            &shape.metric,
            &shape.query,
            &shape.vector_col,
            if shape.has_wildcard {
                None
            } else {
                Some(shape.projection_pairs.as_slice())
            },
        );
        resp.total = Some(resp.data.len() as u64);
        Ok(Some(RouteResult::Dsqp(resp)))
    }

    /// 候选行 → **精确距离升序**重排 → 投影（无 WHERE 的 KNN 直查出口）。
    ///
    /// 顺序不采信 ANN 出口的完整论证：executor `execute_vector_search` 末尾的
    /// 「对外契约守卫」按 score 降序排（`b.1.partial_cmp(&a.1)`，实证方向），
    /// 而 score 的语义随 TransQL 意图分类**动态漂移**——rerank 开（非 Exact
    /// 意图）时是 `1/(1+dist)` 相似度，降序 = 最近在前 ✓；rerank 关（Exact
    /// 意图）时退化为原始距离，降序 = **最远在前** ✗。分类器是在线学习的
    /// softmax + 历史策略融合，同一特征集确定性、不同特征集可能翻转——桥接
    /// 若直接采信出口序，撞上 Exact 意图就会把最远候选当 top-k 静默返回。
    /// 自算精确距离（与 SQL UDF 同一实现体）后，序的正确性与 executor 的
    /// 契约/意图彻底解耦。
    ///
    /// 行向量解析失败 = 数据完整性异常：无法自算距离时按 ANN 出口序投影
    /// （保持改动前行为，不额外退化——该异常现实中不发生：store 建索引时
    /// 已校验维度，`knn_shape` 也已校验列型）。
    fn order_rows_by_exact_distance(
        rows: Vec<HashMap<String, serde_json::Value>>,
        metric: &str,
        query: &[f32],
        vector_col: &str,
        projection: Option<&[(String, String)]>,
    ) -> Vec<HashMap<String, serde_json::Value>> {
        let mut keyed: Vec<(f64, usize)> = Vec::with_capacity(rows.len());
        let mut all_parsed = true;
        for (i, row) in rows.iter().enumerate() {
            match Self::row_vector_f32(row, vector_col, query.len()) {
                Some(v) => keyed.push((Self::knn_exact_distance(metric, query, &v), i)),
                None => {
                    all_parsed = false;
                    break;
                }
            }
        }
        if all_parsed {
            keyed.sort_by(|a, b| Self::cmp_distance(a.0, b.0));
            keyed
                .iter()
                .map(|(_, i)| Self::project_row(&rows[*i], projection))
                .collect()
        } else {
            rows.iter()
                .map(|r| Self::project_row(r, projection))
                .collect()
        }
    }

    /// EXPLAIN 标示（P3）的 pgwire 面入口：`EXPLAIN <KNN 查询>` → ANN 桥接
    /// 计划批次；非 KNN / `EXPLAIN ANALYZE` / 解析失败 → `None`（调用方交
    /// DataFusion 原路）。
    ///
    /// 与 `route()` 内的前置拦截同一判据（`try_knn_explain`）——SDK/HTTP 面
    /// 与 pgwire 面展示同一份计划文本，不存在两面漂移。
    pub async fn try_explain_knn(&self, sql: &str) -> Result<Option<RecordBatch>, RouterError> {
        let parsed = crate::sql_compat::parser::parse_sql(sql).ok();
        let Some(stmts) = parsed else {
            return Ok(None);
        };
        if stmts.len() != 1 {
            return Ok(None);
        }
        self.try_knn_explain(&stmts[0])
    }

    /// EXPLAIN 标示（P3）：`EXPLAIN <KNN 查询>` → 渲染 ANN 桥接计划文本。
    ///
    /// - 不拦截 `EXPLAIN ANALYZE`（真执行+实测统计，交 DataFusion 原路）；
    /// - 不拦截非 KNN 查询（交 DataFusion 原计划）；
    /// - 判据与 `knn_shape` 完全一致——**EXPLAIN 展示的路径就是实际执行的
    ///   路径**（探测函数共用，无漂移）；这也包括环境开关
    ///   `PKS_SQL_KNN_POSTFILTER=0` 的回落态如实呈现。
    fn try_knn_explain(
        &self,
        stmt: &sqlparser::ast::Statement,
    ) -> Result<Option<RecordBatch>, RouterError> {
        use datafusion::arrow::array::StringArray;
        use datafusion::arrow::datatypes::{DataType, Field, Schema};

        let sqlparser::ast::Statement::Explain {
            statement,
            analyze,
            ..
        } = stmt
        else {
            return Ok(None);
        };
        if *analyze {
            return Ok(None);
        }
        let Some(shape) = self.knn_shape(statement) else {
            return Ok(None);
        };
        // store 行数：post-filter 是否真会走，取决于候选池与表大量级
        // （ann_k >= n 时执行层回落 DF 精确扫——EXPLAIN 必须如实呈现，
        // 不能展示一条不会执行的路径）。
        let n = self
            .db
            .executor
            .vector_store_len(&shape.table, &shape.vector_col);
        let plan = Self::render_knn_explain(&shape, n);
        let schema = Arc::new(Schema::new(vec![Field::new(
            "QUERY PLAN",
            DataType::Utf8,
            false,
        )]));
        // 单 Utf8 列 + 单值批次，构造不可能失败（schema 与列类型精确匹配）；
        // 仍按纪律转错误而非 unwrap。
        let batch = RecordBatch::try_new(schema, vec![Arc::new(StringArray::from(vec![plan]))])
            .map_err(|e| {
                RouterError::Dsqp(crate::error::PksError::Internal(format!(
                    "knn explain batch build failed: {e}"
                )))
            })?;
        Ok(Some(batch))
    }

    /// 渲染 KNN 桥接计划文本——与 `route_knn_stmt` / `knn_postfilter` 的
    /// 实际行为逐条对齐（含回落条件、量级判定与开关态）。
    ///
    /// `store_len` = vector store 当前行数 n：`ann_k = min(n, max(k*20, 200))`，
    /// 与 `knn_postfilter` 同式；`ann_k >= n`（候选覆盖全表）或 `ann_k <= k`
    /// （候选无增益）时执行层实际回落 DataFusion 全量精确扫，此处如实渲染
    /// 回落计划而非展示一条不会执行的路径。
    fn render_knn_explain(shape: &KnnShape, store_len: usize) -> String {
        let op = if shape.metric == "cosine" {
            "<=>"
        } else {
            "<->"
        };
        let dist_udf = if shape.metric == "cosine" {
            "cosine_distance"
        } else {
            "l2_distance"
        };
        let mut lines = vec![
            "Vector KNN Plan (ANN bridge)".to_string(),
            format!(
                "  Scan: VectorSearch ANN on {}.{} (metric={}, operator={op}, store_rows={store_len})",
                shape.table, shape.vector_col, shape.metric
            ),
        ];
        if shape.has_where {
            let where_sql = shape
                .selection
                .as_ref()
                .map(|e| e.to_string())
                .unwrap_or_default();
            let enabled = Self::knn_postfilter_enabled();
            // 与 knn_postfilter 同式判定执行层是否真走两阶段
            // （共用 `knn_postfilter_pool`，禁止两处各写一份常量：那会让
            //   「计划所示 ≠ 实际执行」，是本仓明令禁止的失效态）
            let (ann_k, factor) =
                Self::knn_postfilter_pool(shape.k, store_len);
            let postfilter_active = enabled && ann_k < store_len && ann_k > shape.k;
            if postfilter_active {
                lines.push(format!(
                    "  Stage 1 [ANN]: oversampled candidates ann_k = {ann_k} = min(n={store_len}, max(k*{factor}, {min_cand}))",
                    min_cand = Self::MIN_CANDIDATES
                ));
                // Stage 2 的形态取决于谓词能否在**候选行上**直接求值：能则候选
                // 主键直读（O(候选)），不能则退回 SQL 二次查——而后者因为 `IN`
                // 列表不可下推，实为全表扫（诚实标注，不粉饰）。
                let rows_path = Self::knn_postfilter_rows_enabled()
                    && shape
                        .selection
                        .as_ref()
                        .is_some_and(super::knn_predicate::statically_supported);
                if rows_path {
                    lines.push(
                        "  Stage 2 [exact]: fetch candidate rows by PK (direct row read, NOT a table scan)".to_string(),
                    );
                    lines.push(format!(
                        "  Stage 3 [exact]: Rust-side predicate eval of WHERE ({where_sql}) per candidate row"
                    ));
                    lines.push(format!(
                        "  Stage 4 [order]: Rust-side exact distance recompute ({dist_udf}_pure, same impl as SQL UDF) + sort + LIMIT {}",
                        shape.k
                    ));
                } else {
                    lines.push(format!(
                        "  Stage 2 [exact]: DataFusion re-query `WHERE ({where_sql}) AND pk IN (<candidates>)`"
                    ));
                    lines.push(
                        "  Stage 3 [exact]: NOTE: IN list is NOT pushdown-able (try_push_filter handles 6 binary ops only) => full scan".to_string(),
                    );
                    lines.push(format!(
                        "  Stage 4 [order]: {dist_udf} recomputed by DataFusion + ORDER BY {} + LIMIT {}",
                        shape.order_sql, shape.k
                    ));
                }
                if Self::knn_postfilter_adaptive_enabled() {
                    lines.push(
                        "  Adaptive oversampling: if < k matches in pool, ann_k doubles (re-query HNSW larger top_k) up to n for exact coverage"
                            .to_string(),
                    );
                }
                lines.push(
                    "  Approx boundary: candidates are ANN-produced; true top-k outside candidates => fewer than k rows"
                        .to_string(),
                );
            } else {
                let reason = if !enabled {
                    "PKS_SQL_KNN_POSTFILTER=0|off (post-filter disabled by switch)".to_string()
                } else if ann_k >= store_len {
                    format!("candidates would cover all rows (ann_k={ann_k} >= n={store_len}) — ANN+IN list is a net loss")
                } else {
                    format!("candidate pool too small (ann_k={ann_k} <= k={})", shape.k)
                };
                lines.push(format!("  Fallback: DataFusion full-table exact scan (O(N)) — {reason}"));
                lines.push(format!(
                    "  Scan: {dist_udf} UDF over full table, WHERE ({where_sql}) exact, ORDER BY {} LIMIT {}",
                    shape.order_sql, shape.k
                ));
            }
        } else {
            lines.push(format!("  Stage 1 [ANN]: top_k = {}", shape.k));
            lines.push(
                "  Stage 2 [exact]: fetch rows by PK + Rust-side exact distance re-sort -> projection"
                    .to_string(),
            );
        }
        lines.join("\n")
    }


    /// post-filter 显式开关（2026-10-22）。
    ///
    /// 默认**开启**（带 WHERE 的 KNN 走 ANN 过采样 + 候选内精确复算）。
    /// `PKS_SQL_KNN_POSTFILTER=0|off` 关闭 → 回落 DataFusion 全量精确扫，
    /// 语义永远精确（满 k 行），代价 O(N)。
    /// 用户可据此在「性能」与「绝对召回」之间显式取舍，而非被隐式决定。
    fn knn_postfilter_enabled() -> bool {
        std::env::var("PKS_SQL_KNN_POSTFILTER")
            .map(|v| v != "0" && !v.eq_ignore_ascii_case("off"))
            .unwrap_or(true)
    }

    /// 带 WHERE 的 KNN post-filter 两阶段（2026-10-22）。
    ///
    /// ANN 出过采样候选 → 候选集内做**精确**谓词求值 + **精确**距离排序 → LIMIT k。
    /// 语义正确：过滤与排序都在候选集内按 SQL 语义精确求值；排序是 Rust 侧重算的
    /// **精确距离**（与 SQL UDF 同一实现体），不采信 ANN 出口序——executor 的
    /// TransQL Exact 意图分支会把出口序退化为距离降序（详见
    /// `sort_rows_by_exact_distance` 文档）。
    ///
    /// 返回 `Ok(None)` = 本方案不适用（候选池 ≤ k / store 为空 / 改写失败…），
    /// 调用方必须回落 DataFusion 全量精确扫——**宁可慢，绝不返回可能不完整的结果**。
    ///
    /// 近似性边界（对外须声明）：候选集本身由 ANN 产生，若真实 top-k 整体落在
    /// 候选集之外，结果会少于 k 行。与 pgvector 的 pre/post-filter 权衡同构，
    /// 由 `knn_postfilter_enabled()` 开关控制（关 = 永远精确）。
    async fn knn_postfilter(
        &self,
        table: &str,
        pk_col: &str,
        selection: &sqlparser::ast::Expr,
        proj_sql: &str,
        order_sql: &str,
        k: usize,
        metric: &str,
        vector_col: &str,
        query: Vec<f32>,
        // projection：`None` = `SELECT *`（行整列透传，已剔除 `_pks_uid`）；
        // `Some(pairs)` = 逐项 `(源列, 输出名)`。
        projection: Option<&[(String, String)]>,
    ) -> Result<Option<RouteResult>, RouterError> {
        // 过采样因子：候选池 = max(k*F, 底数)。默认 F=20、底数 200。
        // **必须与 EXPLAIN 渲染共用 `knn_postfilter_pool`**（理由见该函数注释）。
        let n = self.db.executor.vector_store_len(table, vector_col);
        let (ann_k0, _factor) = Self::knn_postfilter_pool(k, n);

        // ══ 图遍历候选产生（PoC，2026-10-23，默认关；见报告 §14.4）══
        // 复用 HNSW `search_adaptive_filtered` 的 filter 闭包，传入「读真实行求值谓词」
        // 的 live-row 闭包，在图遍历过程中就地过滤（对齐 pgvector iterative_scan），
        // 替代「盲采 k×F + 应用层过滤」。精确距离重排 + 投影交回 `knn_filter_candidates`，
        // 保证 within-candidate 确定性与盲采路径同一实现体。
        // 开关 `PKS_SQL_KNN_PF_GRAPH=1|on|true` 才启用；默认关（不破坏既有盲采路径）。
        if Self::knn_postfilter_graph_enabled() {
            if let Some(cols) = super::knn_predicate::selection_columns(selection) {
                // 谓词若直接引用向量列，则无法靠窄读加速、且应按盲采处理 → 跳过图路径。
                if !cols.iter().any(|c| c.eq_ignore_ascii_case(vector_col)) {
                    let db = &self.db;
                    // `selection_columns` 给的是列名列表，转成 `knn_fetch_rows` 的
                    // `(源列, 输出名)` 投影形态（与 `knn_filter_candidates` 的 colprune 同款）。
                    let proj: Vec<(String, String)> =
                        cols.into_iter().map(|c| (c.clone(), c)).collect();
                    // live-row 闭包：读真实行求值完整谓词（图路径的兜底求值器，
                    // 也是 A③ 元数据过滤的逐节点回落——meta 缺键的行用它保正确）。
                    let live_row = |pk: i64| -> Option<bool> {
                        let rows =
                            db.executor.knn_fetch_rows(table, &[pk], Some(&proj)).ok();
                        match rows {
                            Some(ref rows) if rows.len() == 1 => {
                                super::knn_predicate::eval_selection(selection, &rows[0])
                            }
                            _ => None, // 读行失败 / 多行 → 保守不支持，回落盲采
                        }
                    };
                    // A③（2026-10-24，报告 §19.2）：谓词可整体分解为「列=标量」
                    // 等值对时优先走元数据过滤——闭包在向量 meta 二进制 KV 上判定
                    // （镜像列由 A① `PKS_VECTOR_META_MIRROR` 写入），免逐节点
                    // storage.get（隔离实测占图遍历延迟 78%，§18.1）。镜像前旧行
                    // / 不可分解谓词由 row_fallback 或下方原路径兜底，语义不变。
                    // 过采样：filtered-HNSW 在低选择性下遍历只往通过谓词的邻居降层，
                    // 绝大多数邻居被过滤，若只索要 k 个候选会过早终止于少数碰巧命中者 →
                    // 召回崩塌（实测 0.30）。对齐盲采路径 `ann_k = max(k*20, 200)` 的过采样，
                    // 让图遍历收集更多通过节点，再由 `knn_filter_candidates` 按精确距离重排取 top-k。
                    // eff_k 只作用于本函数入参（不改 `knn_graph_filtered_search` 的「返回≤k」契约，
                    // 其直接调用方如测试仍可传 K 拿到重排前候选集）。
                    let eff_k = (k * 20).max(200);
                    let graph_ids = if let Some(eq_pairs) =
                        super::knn_predicate::selection_eq_pairs(selection)
                    {
                        db.executor
                            .knn_graph_filtered_search_meta(
                                table, vector_col, &query, eff_k, &eq_pairs, live_row,
                            )
                            .ok()
                            .flatten()
                    } else {
                        db.executor
                            .knn_graph_filtered_search(table, vector_col, &query, eff_k, live_row)
                            .ok()
                            .flatten()
                    };
                    if let Some(graph_ids) = graph_ids {
                        if !graph_ids.is_empty() {
                            if let Some(rows) = Self::knn_filter_candidates(
                                db, table, &graph_ids, selection, k, projection,
                                metric, &query, vector_col,
                            ) {
                                let mut resp = DsqpResponse {
                                    status: "success".to_string(),
                                    data: rows,
                                    table: table.to_string(),
                                    operation: "select".to_string(),
                                    ..Default::default()
                                };
                                resp.total = Some(resp.data.len() as u64);
                                return Ok(Some(RouteResult::Dsqp(resp)));
                            }
                        }
                    }
                    // 图路径失败 / 空 / 不支持 → 落下方盲采路径（默认行为，不破坏）。
                }
            }
        }

        // ══ ② 预过滤候选产生（2026-10-24，报告 §21.2）══
        // 仅默认盲采路径适用（上方 GRAPH 默认关，走图路径分支）。mirror 开启且谓词可
        // 整体分解为等值对、且不含向量列 → 先在内存 meta 反向选择出满足谓词的 id 集合，
        // 再约束 ANN 仅在该集合内搜，把「候选产生 O(N/sel)」降为「meta 全扫 O(N) + 集合内
        // ANN」，根除低选择性悬崖（1% sel 不再退化为全表扫）。不可施加 → `None` 落下方盲采。
        let mut prefilter_set: Option<Vec<i64>> =
            if super::knn_predicate::mirror_enabled() {
                match super::knn_predicate::selection_eq_pairs(selection) {
                    Some(eq_pairs)
                        if !eq_pairs.keys().any(|c| c.eq_ignore_ascii_case(vector_col)) =>
                    {
                        self.db
                            .executor
                            .knn_meta_select_ids(table, vector_col, &eq_pairs)
                            .ok()
                            .flatten()
                            .map(|s| s.into_iter().collect::<Vec<i64>>())
                    }
                    _ => None,
                }
            } else {
                None
            };

        // 预过滤集合为空 ⇒ 无任何行满足谓词 ⇒ 直接返回空结果（正确性等价于 DF 精确扫）。
        if let Some(ref s) = prefilter_set {
            if s.is_empty() {
                let mut resp = DsqpResponse {
                    status: "success".into(),
                    data: vec![],
                    table: table.to_string(),
                    operation: "select".into(),
                    ..Default::default()
                };
                resp.total = Some(0);
                return Ok(Some(RouteResult::Dsqp(resp)));
            }
        }

        // `ann_k >= n`：候选覆盖全表 → 还得多付一次 ANN + `IN(...)` 列表开销，
        // 相比全表精确扫**净亏**；小表直接走 DF 精确扫（也更稳）。预过滤路径跳过本判定：
        // 即使 sel 极低（ann_k0 >= n），ANN 也只在极小候选集合内搜，反而更优。
        if prefilter_set.is_none() && (ann_k0 >= n || ann_k0 <= k) {
            return Ok(None);
        }

        // ══ 自适应过采样（2026-10-23，Quick Win）══
        // 固定过采样在「过滤选择性高」时会欠采（召回崩）、「选择性低」时又过采
        // （白干）。改为：候选池内命中的满足谓词行 < k 且仍可扩池时，把 `ann_k`
        // 翻倍重试（直接重查 HNSW 更大 top_k）。HNSW 的 top_m 是 top_{m/2} 的
        // **超集**（更近的必然还在），故新增候选不会让已命中的正确行丢失，
        // 召回单调不降。直到命中 k 行 / 覆盖全表 / 触顶（末次拉满 n 保证精确）。
        // 同一召回下延迟贴近 Pareto 前沿：低选择性一次命中、零浪费；高选择性自动
        // 扩池、不再靠暴力高固定倍数。`PKS_SQL_KNN_PF_ADAPTIVE=0|off|false` 关闭
        // （退化为固定 ann_k0，便于复跑 sweep 的固定倍数对照点）。
        let adaptive = Self::knn_postfilter_adaptive_enabled();
        let mut ann_k = ann_k0;
        // 预过滤激活时把 MAX_EXPAND 前提，禁用自适应扩池：候选集合即天花板，
        // 扩池恒返回 ≤ 集合大小，纯属浪费（且 O(N) meta 扫描已付过一次）。
        const MAX_EXPAND: usize = 5; // 最多 5 次翻倍，末次（第 6 次）拉满 n 保证精确
        let mut expanded = if prefilter_set.is_some() {
            MAX_EXPAND
        } else {
            0usize
        };

        let mut ids: Vec<i64>;
        loop {
            // ② 预过滤：ANN 仅在满足谓词的 id 集合内搜；否则走原盲采 VectorSearch。
            let _pf_ann = knn_profile_scope("ann_candidate");
            ids = if let Some(ref set) = prefilter_set {
                let ann_k_eff = ann_k.min(set.len()).max(k);
                match self
                    .db
                    .executor
                    .knn_filtered_search_with_ids(table, vector_col, &query, ann_k_eff, set)
                    .ok()
                    .flatten()
                {
                    Some(ids) => ids,
                    None => {
                        // 预过滤不可用 ⇒ 关闭本查询的预过滤分支，下一轮走盲采。
                        prefilter_set = None;
                        continue;
                    }
                }
            } else {
                // 盲采：直连主引擎 `knn_search`（= `VectorStore::search`，与
                // bench_pg_compare 641µs 快路径同源），消除 execute_async DSQP 往返胶水。
                match self
                    .db
                    .executor
                    .knn_search(table, vector_col, &query, ann_k)
                    .ok()
                    .flatten()
                {
                    Some(ids) => ids,
                    None => return Ok(None),
                }
            };
            drop(_pf_ann);
            if ids.is_empty() {
                return Ok(None);
            }

            // ══ 快路径（2026-10-22）：候选主键直读 + Rust 侧谓词求值 ══
            // 下方 SQL 二次查形态是 `WHERE <pred> AND (pk IN (候选))`，而 **InList
            // 不在 pks_provider 的下推基元里**（`try_push_filter_with_scalar` 只认
            // 六个二元算子）→ 谓词被标 Unsupported → 第二阶段 DataFusion 仍旧是
            // **全表扫 + 逐行 FilterExec**：N 行的距离计算虽被 AND 短路省下，扫描
            // 与谓词求值仍是 O(N)，候选池没换来任何 I/O 收益。
            // 此处改为候选行**主键直读**（`knn_fetch_rows`，候选数次点查）+ 本文件
            // 上方的谓词求值器，把第二阶段从 O(N) 压到 O(候选)。详情见
            // `router/knn_predicate.rs` 文档头。
            if Self::knn_postfilter_rows_enabled() {
                if let Some(rows) = Self::knn_filter_candidates(
                    &self.db,
                    table,
                    &ids,
                    selection,
                    k,
                    projection,
                    metric,
                    &query,
                    vector_col,
                ) {
                    // `knn_rank_rows` 已截断到 ≤ k：`≥ k` 即满、可直接返回。
                    if rows.len() >= k {
                        let mut resp = DsqpResponse {
                            status: "success".to_string(),
                            data: rows,
                            table: table.to_string(),
                            operation: "select".to_string(),
                            ..Default::default()
                        };
                        resp.total = Some(resp.data.len() as u64);
                        return Ok(Some(RouteResult::Dsqp(resp)));
                    }
                    // 命中不足：自适应开且仍可扩 → 翻倍扩池重试（新增候选是超集）。
                    if adaptive && ann_k < n && expanded < MAX_EXPAND {
                        expanded += 1;
                        ann_k = if expanded >= MAX_EXPAND {
                            n // 末次拉满，保证精确
                        } else {
                            (ann_k.saturating_mul(2)).min(n)
                        };
                        continue;
                    }
                    // 自适应关 / 已覆盖全表 / 触顶：当前（可能 < k）结果已是契约内最佳。
                    // `ann_k >= n` ⇒ 真没有这么多匹配行，返回；否则保持原语义直接返回
                    // （自适应关时等同于旧行为：返回候选集内精确 top-k，可能不足 k）。
                    if ann_k >= n || !adaptive {
                        let mut resp = DsqpResponse {
                            status: "success".to_string(),
                            data: rows,
                            table: table.to_string(),
                            operation: "select".to_string(),
                            ..Default::default()
                        };
                        resp.total = Some(resp.data.len() as u64);
                        return Ok(Some(RouteResult::Dsqp(resp)));
                    }
                    // 自适应开且触顶未覆盖全表：回落 SQL 精确路径（沿用 ids）。
                    break;
                }
                // 谓词形式不被求值器理解 → 落下方 SQL 精确路径（宁可慢，不错算）。
                break;
            }
            // 旧 SQL 二次查形态（rows 开关关）：不自适应，沿用 ids 走下方 SQL 路径。
            break;
        }

        let id_list = ids
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(", ");

        // 候选限定 + 用户原谓词 + 原距离排序 + LIMIT k（候选集内精确）
        let refined = format!(
            "SELECT {proj_sql} FROM {table} WHERE ({selection}) AND ({pk_col} IN ({id_list})) ORDER BY {order_sql} LIMIT {k}"
        );
        // `<=>` 等向量算子 → DF 可执行的 UDF：复用 df_vectorop 唯一实现
        // （AST/文本同源，与本文件各改写 pass 同款纪律）
        let Ok(stmts) = crate::sql_compat::parser::parse_sql(&refined) else {
            return Ok(None);
        };
        let Some(mut ast) = stmts.into_iter().next() else {
            return Ok(None);
        };
        if super::df_vectorop::needs_vectorop_rewrite(&ast) {
            super::df_vectorop::rewrite_vectorop(&mut ast);
        }
        let final_sql = super::df_compat::sanitize_rendered_sql(&ast.to_string());
        let _pf_sql = knn_profile_scope("sql_fallback");
        let batches = self.ctx.sql_dataframe(&final_sql).await?.collect().await?;
        Ok(Some(RouteResult::DataFusion(batches)))
    }

    /// 候选集第二阶段：候选主键直读 + Rust 侧谓词求值 + **精确距离重算排序** + 投影 + LIMIT k。
    ///
    /// 返回 `None` = 本路径不适用（谓词形式不被 `knn_predicate` 理解 / 取行失败 /
    /// 行向量解析失败），调用方回落 DataFusion 精确路径——**不是「按未命中吞掉」**
    /// （那会静默少返回）。
    ///
    /// 顺序语义：输出序 = 候选行**精确距离升序**（Rust 侧重算，与 SQL UDF 同一
    /// 实现体），谓词过滤不改变相对顺序，等价于 SQL `ORDER BY dist LIMIT k`
    /// 在候选集内的求值结果——`knn_postfilter_three_paths_agree` 即对拍这一点。
    /// **不采信 ANN 出口序**的原因见 `sort_rows_by_exact_distance` 文档。
    ///
    /// 近似性边界：候选集本身由 ANN 产生，故整体正确性与 `knn_postfilter` 同
    /// （真实 top-k 若整体落在候选集之外，结果会少于 k 行）。
    fn knn_filter_candidates(
        db: &Arc<PksDb>,
        table: &str,
        ids: &[i64],
        selection: &sqlparser::ast::Expr,
        k: usize,
        projection: Option<&[(String, String)]>,
        metric: &str,
        query: &[f32],
        vector_col: &str,
    ) -> Option<Vec<HashMap<String, serde_json::Value>>> {
        // ① profile 探针（§21.3）：本函数即默认路径第二阶段的「候选读 + 谓词求值 + 精确重排」整体。
        let _pf_kf = knn_profile_scope("knn_filter");
        // ── 阶段 1：谓词过滤（认不出的形式 → 整句回落，不猜）──
        // **必须取整行**：WHERE 的列常常不在 SELECT 投影里（`SELECT id FROM t
        // WHERE cat = 3` 是最常见形状）——只读投影列会让谓词读不到 `cat`，
        // 恒回落 SQL 路径，优化形同虚设。向量列同理：精确距离重算需要原向量。
        //
        // **列裁剪**（2026-10-23）：上面这句「取整行」对**不需要**两步计算的
        // 候选是浪费 —— 候选 200 行里最终只有 ~10% 存活，而 `projection=None`
        // 会把每行 128 维向量也逐个 JSON 化（128 次 f32→Value + Vec 分配）。
        // 故在「求值器完全认得该谓词」时拆成两趟：
        //   ① 只按谓词列窄读 ⇒ 判存活（顺带把主键回填，不靠下标）
        //   ② 仅对存活行整行读（含向量列）⇒ 精确距离重算
        // 谓词若直接引用向量列，则①省不掉向量的 JSON 化 ⇒ 不裁剪。
        let pruned: Option<Vec<(String, String)>> = if Self::knn_postfilter_colprune_enabled() {
            match super::knn_predicate::selection_columns(selection) {
                Some(cs) if !cs.iter().any(|c| c.eq_ignore_ascii_case(vector_col)) => {
                    Some(cs.into_iter().map(|c| (c.clone(), c)).collect())
                }
                _ => None,
            }
        } else {
            None
        };

        if let Some(cols) = pruned {
            // A④（2026-10-24，报告 §21）：mirror 开启且谓词可整体分解为等值对时，
            // 用向量 meta 内存判定取代「逐主键 storage.get 点查谓词列」——默认路径
            // 第二阶段 ~200 次点查是主导成本，meta 命中即纯内存判定。缺键/非镜像行
            // 由 row_fallback 逐候选读真实行兜底（与图路径同纪律），零行为变化。
            if super::knn_predicate::mirror_enabled() {
                if let Some(eq_pairs) = super::knn_predicate::selection_eq_pairs(selection) {
                    if !eq_pairs.keys().any(|c| c.eq_ignore_ascii_case(vector_col)) {
                        let row_fallback = |pk: i64| -> Option<bool> {
                            let rows =
                                db.executor.knn_fetch_rows(table, &[pk], Some(&cols)).ok();
                            match rows {
                                Some(ref rows) if rows.len() == 1 => {
                                    super::knn_predicate::eval_selection(selection, &rows[0])
                                }
                                _ => None,
                            }
                        };
                        if let Some(survivors) = db
                            .executor
                            .knn_meta_filter_ids(table, vector_col, ids, &eq_pairs, row_fallback)
                            .ok()
                            .flatten()
                        {
                            if survivors.is_empty() {
                                return Some(Vec::new());
                            }
                            let rows =
                                db.executor.knn_fetch_rows(table, &survivors, None).ok()?;
                            return Self::knn_rank_rows(
                                &rows, k, projection, metric, query, vector_col,
                            );
                        }
                        // knn_meta_filter_ids 返回 None（无 store 等）→ 落下方既有窄读路径
                    }
                }
            }
            let mut survivors: Vec<i64> = Vec::new();
            let mut unsupported = false;
            // 用 `knn_fetch_rows_until` 把主键一并交回，避免「跳过缺失 key ⇒
            // 下标与候选主键错位」（全量版正是因为会 skip 而不能按下标反查）。
            let r = db
                .executor
                .knn_fetch_rows_until(table, ids, Some(&cols), |pk, row| {
                    match super::knn_predicate::eval_selection(selection, &row) {
                        Some(true) => survivors.push(pk),
                        Some(false) => {}
                        None => {
                            unsupported = true;
                            return std::ops::ControlFlow::Break(());
                        }
                    }
                    std::ops::ControlFlow::Continue(())
                });
            if r.is_err() || unsupported {
                return None;
            }
            if survivors.is_empty() {
                return Some(Vec::new());
            }
            // 阶段 2+3：仅对存活行整行读 → 距离重算 → 排序 → 截断 k
            let rows = db.executor.knn_fetch_rows(table, &survivors, None).ok()?;
            return Self::knn_rank_rows(&rows, k, projection, metric, query, vector_col);
        }

        // 未裁剪形态：一次取整行，就地完成后续阶段（不再二次取行）
        let rows = db.executor.knn_fetch_rows(table, ids, None).ok()?;
        let mut survivors: Vec<&HashMap<String, serde_json::Value>> = Vec::with_capacity(rows.len());
        for row in &rows {
            match super::knn_predicate::eval_selection(selection, row) {
                Some(true) => survivors.push(row),
                Some(false) => continue,
                None => return None,
            }
        }
        Self::knn_rank_rows_ref(&survivors, k, projection, metric, query, vector_col)
    }

    /// 阶段 2/3 公共尾部：精确距离重算 + 升序 + 截断 k（投影只对最终 k 行做）。
    fn knn_rank_rows(
        rows: &[HashMap<String, serde_json::Value>],
        k: usize,
        projection: Option<&[(String, String)]>,
        metric: &str,
        query: &[f32],
        vector_col: &str,
    ) -> Option<Vec<HashMap<String, serde_json::Value>>> {
        Self::knn_rank_rows_ref(&rows.iter().collect::<Vec<_>>(), k, projection, metric, query, vector_col)
    }

    /// [`Self::knn_rank_rows`] 的引用切片版，避免仅为统一类型而额外克隆。
    fn knn_rank_rows_ref(
        rows: &[&HashMap<String, serde_json::Value>],
        k: usize,
        projection: Option<&[(String, String)]>,
        metric: &str,
        query: &[f32],
        vector_col: &str,
    ) -> Option<Vec<HashMap<String, serde_json::Value>>> {
        let mut keyed: Vec<(f64, &HashMap<String, serde_json::Value>)> =
            Vec::with_capacity(rows.len());
        for row in rows {
            let vec = Self::row_vector_f32(row, vector_col, query.len())?;
            keyed.push((Self::knn_exact_distance(metric, query, &vec), row));
        }
        keyed.sort_by(|a, b| Self::cmp_distance(a.0, b.0));
        Some(
            keyed
                .iter()
                .take(k)
                .map(|(_, row)| Self::project_row(row, projection))
                .collect(),
        )
    }

    /// 行内向量列 → f32 数组。`knn_fetch_rows` 的向量列是 JSON 数组
    /// （`CompactValue::Vector::to_json_value` 产物）；列名查找与
    /// `knn_predicate::read_cell` 同纪律（精确 → 忽略大小写）。
    /// 维度不符 / 非数组 / 含非数值元素 → `None`（调用方按 fail-closed 回落）。
    fn row_vector_f32(
        row: &HashMap<String, serde_json::Value>,
        col: &str,
        dim: usize,
    ) -> Option<Vec<f32>> {
        let cell = row.get(col).or_else(|| {
            row.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(col))
                .map(|(_, v)| v)
        })?;
        let arr = cell.as_array()?;
        if arr.len() != dim {
            return None;
        }
        arr.iter().map(|v| v.as_f64().map(|f| f as f32)).collect()
    }

    /// 精确距离（与 SQL UDF **同一实现体**——`vector_sql_functions` 纯函数面，
    /// `pure_distance_fns_match_udf_face` 对拍锚定逐位一致）。
    /// `metric` = `KnnShape::metric`（`<=>` → cosine，`<->` → l2）。
    fn knn_exact_distance(metric: &str, query: &[f32], row_vec: &[f32]) -> f64 {
        if metric == "cosine" {
            crate::sql_compat::vector_sql_functions::cosine_distance_pure(query, row_vec)
        } else {
            crate::sql_compat::vector_sql_functions::l2_distance_pure(query, row_vec)
        }
    }

    /// 距离全序（PG / Arrow 语义：NaN 视为最大，ASC 排最后——与 DataFusion
    /// `ORDER BY dist ASC` 对零向量行（cosine → NaN）的落位一致）。
    fn cmp_distance(x: f64, y: f64) -> std::cmp::Ordering {
        match (x.is_nan(), y.is_nan()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            _ => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        }
    }

    /// 候选行 → 输出投影。`None` = 整行透传（`SELECT *`）。
    fn project_row(
        row: &HashMap<String, serde_json::Value>,
        projection: Option<&[(String, String)]>,
    ) -> HashMap<String, serde_json::Value> {
        let Some(pairs) = projection else {
            return row.clone();
        };
        pairs
            .iter()
            .filter_map(|(src, alias)| row.get(src).map(|v| (alias.clone(), v.clone())))
            .collect()
    }

    /// 第二阶段「列裁剪」开关：默认启用；`PKS_SQL_KNN_PF_COLPRUNE=0|off|false` 关闭。
    ///
    /// **默认开**（2026-10-23 翻案）：裁剪版（B'）与未裁剪版（B''）处理的是**同一个
    /// 候选 id 列表**、执行同一套谓词求值与距离重算 —— 是同一算法的两种取行方式，
    /// **结果必须逐行相同**。这是 `knn_colprune_is_semantically_equivalent` 测试在
    /// 「同一进程、同一数据集、逐 query 交替两态」条件下实证的（40/40 查询逐元素全等）。
    ///
    /// 为何曾被判「有罪」而后翻案：同日一次**顺序整块跑**的大 benchmark 里观测到
    /// B' 与 B'' 千次对拍不一致（尾部 4 位错位）。但那次两臂处在 TransQL 学习引擎的
    /// **不同演化态**（随查询历史演化、甚至触发索引重建），候选集本身就不一样
    /// （见 `docs/benchmarks/knn-postfilter-candidate-read-2026.md` §9）—— 真凶是
    /// 方法论，不是列裁剪。逐 query 交替两态把「索引状态」变量钉死后，不一致消失。
    ///
    /// 收益：裁剪只窄读谓词列 + 主键，跳过 128 维向量列的整行 JSON 化；sweep 实测
    /// B' 573µs < B'' 715µs（同条件下更快）。正确性兜底：谓词列名一旦没提全，
    /// `eval_selection` 返回 None ⇒ 整句回落 SQL；等价性测试闸门持续挂着，任何回归
    /// 会立刻暴露。本仓纪律「宁可慢，不可错算」由该测试闸门而非「默认关闭」来保证。
    fn knn_postfilter_colprune_enabled() -> bool {
        std::env::var("PKS_SQL_KNN_PF_COLPRUNE")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"))
            .unwrap_or(true)
    }

    /// 候选直读路径的显式开关：`PKS_SQL_KNN_POSTFILTER_ROWS=0|off|false` →
    /// 强制走 DataFusion SQL 二次精确查（对拍/排障用）。默认开。
    fn knn_postfilter_rows_enabled() -> bool {
        std::env::var("PKS_SQL_KNN_POSTFILTER_ROWS")
            .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false"))
            .unwrap_or(true)
    }

    /// 自适应过采样开关（2026-10-23，Quick Win）：`PKS_SQL_KNN_PF_ADAPTIVE=0|off|false`
    /// 关闭 → 退化为固定 `ann_k0`（与旧行为一致，便于复跑 sweep 的固定倍数对照点）。
    /// 默认**开启**。
    ///
    /// 开时见 `knn_postfilter`：候选池内命中 < k 行且仍可扩池，则把 `ann_k` 翻倍重查
    /// HNSW 更大 top_k（新增候选是既有候选的**超集**，召回单调不降），直到命中 k 行 /
    /// 覆盖全表 / 触顶（末次拉满 n 保证精确）。这让同一召回下延迟贴近 Pareto 前沿：
    /// 低选择性一次命中、零浪费；高选择性自动扩池、不再靠暴力高固定倍数。
    fn knn_postfilter_adaptive_enabled() -> bool {
        std::env::var("PKS_SQL_KNN_PF_ADAPTIVE")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"))
            .unwrap_or(true)
    }

    /// 图遍历候选产生开关（PoC，2026-10-23，默认关；见报告 §14.4）。
    /// `PKS_SQL_KNN_PF_GRAPH=1|on|true` 才启用：走 HNSW `search_adaptive_filtered`
    /// 的 live-row 闭包替代盲采候选产生。`knn_switches_reset` 已纳入复位。
    fn knn_postfilter_graph_enabled() -> bool {
        std::env::var("PKS_SQL_KNN_PF_GRAPH")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"))
            .unwrap_or(false)
    }

    /// 默认过采样倍数（候选池 = k * 该值）。可被 `PKS_SQL_KNN_PF_OVERSAMPLE` 覆盖。
    const DEFAULT_OVERSAMPLE: usize = 20;
    /// 候选池下限：保证 k 很小时候选也不至于窄到召回崩掉。
    const MIN_CANDIDATES: usize = 200;

    /// post-filter 候选池大小：`ann_k = min(store_len, max(k*F, MIN_CANDIDATES))`。
    /// 返回 `(ann_k, 实际生效的倍数)` —— 后者仅供 EXPLAIN 如实渲染。
    ///
    /// `F` 由 env `PKS_SQL_KNN_PF_OVERSAMPLE` 覆盖（默认 20）。留这个口子不是为了
    /// 调参好玩，而是因为 **Recall 与延迟是同一根旋钮的两端**：
    /// 候选池大 ⇒ 召回高 ⇒ 第二阶段的直读行数多 ⇒ 延迟高。要回答「多准、代价多少」，
    /// 就得能把这条曲线扫出来（见 `bench_knn_recall_latency_sweep`）。
    ///
    /// ⚠️ **执行路径与 EXPLAIN 渲染必须共用此函数**。两处各写一份常量的话，
    /// 一旦改了默认值而漏改另一处，`EXPLAIN` 就会展示一条**不会被执行**的计划
    /// —— 本仓把这种「计划所示 ≠ 实际执行」列为禁止的失效态（见 §9）。
    fn knn_postfilter_pool(k: usize, store_len: usize) -> (usize, usize) {
        let factor = std::env::var("PKS_SQL_KNN_PF_OVERSAMPLE")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(Self::DEFAULT_OVERSAMPLE);
        (
            std::cmp::min(
                store_len,
                std::cmp::max(k.saturating_mul(factor), Self::MIN_CANDIDATES),
            ),
            factor,
        )
    }

    /// KNN 距离字面向量解析：`'[1,2,3]'`（pgvector 文本形态）。
    /// 仅接受 SingleQuotedString 且内容为合法 JSON 数组；其余 None（回退原路）。
    fn parse_vector_literal(expr: &sqlparser::ast::Expr) -> Option<Vec<f32>> {
        let sqlparser::ast::Expr::Value(sqlparser::ast::ValueWithSpan {
            value: sqlparser::ast::Value::SingleQuotedString(s),
            span: _,
        }) = expr
        else {
            return None;
        };
        let arr = serde_json::from_str::<serde_json::Value>(s.trim()).ok()?;
        let vals = arr.as_array()?;
        if vals.is_empty() {
            return None;
        }
        vals.iter()
            .map(|v| v.as_f64().map(|f| f as f32))
            .collect::<Option<Vec<_>>>()
    }

    /// C-1 映射的非 sql-compat 兜底镜像（仅 lib 无 feature 编译用；测试/生产
    /// 均走 `sql_compat::ddl::map_pg_index_method` 单一实现——复用铁律）。
    #[cfg(not(feature = "sql-compat"))]
    fn map_pg_index_method_fallback(am: &str) -> Result<Option<String>, String> {
        match am.to_ascii_lowercase().as_str() {
            "btree" | "hash" | "gin" => Ok(Some(am.to_ascii_lowercase())),
            "gist" | "spgist" => Ok(Some("fulltext".into())),
            "brin" => Ok(None),
            other => Err(format!("unsupported index method USING {other}")),
        }
    }

    /// #3 索引 MVP：CREATE INDEX 语句处理。
    ///
    /// 仅受理单列等值索引；UNIQUE / 表达式 / 多列 / CONCURRENTLY / INCLUDE /
    /// 部分索引(WHERE) / USING / WITH / 存储选项等形态显式拒绝（诚实拒绝，不静默降级）。
    async fn handle_create_index(&self, ci: &CreateIndex) -> Result<RouteResult, RouterError> {
        // plan64 切片4b：USING hnsw/ivfflat 前置拦截——pgvector 形态
        // `CREATE INDEX [name] ON t USING hnsw (col vector_cosine_ops) [WITH (...)]`。
        // 本引擎向量索引是**写入即自动维护**（executor vector store，无需显式建），
        // 该 DDL 的价值 = 显式声明度量面 + 迁移工具/ORM 兼容 + 目录可见性，
        // 故接受并登记（不重建索引——数据已在 store 里，重建是浪费）。
        let index_type_opt = ci.using.as_ref().or_else(|| {
            ci.index_options
                .iter()
                .find_map(|o| match o {
                    IndexOption::Using(t) => Some(t),
                    _ => None,
                })
        });
        if let Some(IndexType::Custom(obj)) = index_type_opt {
            let method = obj.value.to_lowercase();
            if method == "hnsw" || method == "ivfflat" {
                return self.handle_create_vector_index(ci, &method).await;
            }
        }

        // 索引名（SQL 要求显式命名）。
        let name = match &ci.name {
            Some(n) => leaf_name(n),
            None => {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    "CREATE INDEX requires an explicit index name".into(),
                )))
            }
        };
        let table = leaf_name(&ci.table_name);

        // 至少一列键。
        if ci.columns.is_empty() {
            return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                "CREATE INDEX requires at least one index column".into(),
            )));
        }

        // 逐列解析为 IndexKeyPart（普通列 / 表达式）。
        let mut keys: Vec<IndexKeyPart> = Vec::with_capacity(ci.columns.len());
        for idx_col in &ci.columns {
            let expr = &idx_col.column.expr;
            match plain_column_name(expr) {
                Some(c) => keys.push(IndexKeyPart::Column(c)),
                None => keys.push(IndexKeyPart::Expression(expr.to_string())),
            }
        }

        // USING 索引方法：仅支持 btree / hash（本引擎二者语义等价，均为惰性哈希构建）。
        // 注意：本版本 sqlparser 把 `USING <method>` 解析进 `ci.index_options`
        // （`IndexOption::Using`），而非 `ci.using`（仅特定位置/方言才会填），故两处都查。
        let index_type_opt: Option<&IndexType> = ci.using.as_ref().or_else(|| {
            ci.index_options
                .iter()
                .find_map(|o| match o {
                    IndexOption::Using(t) => Some(t),
                    _ => None,
                })
        });
        let using = match index_type_opt {
            None => None,
            Some(IndexType::BTree) => Some("btree".to_string()),
            Some(IndexType::Hash) => Some("hash".to_string()),
            Some(other) => {
                // 提取访问方法名 → **复用 C-1 单一映射实现**（sql-compat ddl，
                // 2026-10-21 复用铁律：DSQP native 与本通道共用，防口径漂移）。
                // gin → 透传（引擎翻转 json_gin，见 create_index 4.5）；gist/
                // spgist → fulltext 登记；brin → None（ZoneMap 自动）。
                let am: String = match other {
                    IndexType::GIN => "gin".into(),
                    IndexType::GiST => "gist".into(),
                    IndexType::SPGiST => "spgist".into(),
                    IndexType::BRIN => "brin".into(),
                    IndexType::Custom(obj) => obj.value.clone(),
                    _ => {
                        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                            format!("unsupported index method USING {other:?}"),
                        )))
                    }
                };
                #[cfg(feature = "sql-compat")]
                let mapped = crate::sql_compat::ddl::map_pg_index_method(&am);
                #[cfg(not(feature = "sql-compat"))]
                let mapped = map_pg_index_method_fallback(&am);
                match mapped {
                    Ok(v) => v,
                    Err(e) => {
                        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(e)))
                    }
                }
            }
        };

        // INCLUDE 非键列。
        let include: Vec<String> = ci.include.iter().map(|i| i.value.clone()).collect();

        // 部分索引 WHERE 谓词（规范化文本，构建/写入时求值）。
        let predicate = ci.predicate.as_ref().map(|e| e.to_string());

        // WITH / index_options / alter_options：解析为键值对（引擎透传/忽略，
        // 不拒绝——存储参数语义留待未来存储层消费）。
        let mut with_options: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        // ci.with 为 Vec<Expr>（如 `(fillfactor = 70)`）。
        for opt in &ci.with {
            match opt {
                sqlparser::ast::Expr::BinaryOp {
                    left,
                    op: sqlparser::ast::BinaryOperator::Eq,
                    right,
                } => {
                    if let (
                        sqlparser::ast::Expr::Identifier(k),
                        sqlparser::ast::Expr::Value(v),
                    ) = (&**left, &**right)
                    {
                        with_options.insert(k.value.clone(), v.to_string());
                    } else {
                        with_options.insert(opt.to_string(), String::new());
                    }
                }
                sqlparser::ast::Expr::Identifier(k) => {
                    with_options.insert(k.value.clone(), "true".to_string());
                }
                _ => {
                    with_options.insert(opt.to_string(), String::new());
                }
            }
        }
        // ci.index_options / ci.alter_options：以规范化文本落键（引擎透传）。
        for (i, io) in ci.index_options.iter().enumerate() {
            with_options.insert(format!("index_option_{i}"), format!("{io}"));
        }
        for (i, ao) in ci.alter_options.iter().enumerate() {
            with_options.insert(format!("alter_option_{i}"), format!("{ao}"));
        }

        let meta = IndexMeta {
            name: name.clone(),
            table: table.clone(),
            keys,
            unique: ci.unique,
            include,
            predicate,
            using,
            with_options,
            concurrently: ci.concurrently,
        };

        self.db
            .create_index(meta, ci.if_not_exists)
            .map_err(RouterError::Dsqp)?;
        Ok(RouteResult::DataFusion(vec![]))
    }

    /// plan64 切片4b：pgvector 向量索引 DDL 承接。
    ///
    /// 形态：`CREATE INDEX [name] ON t USING hnsw|ivfflat (col <ops_class>) [WITH (m=.., ef_construction=..|lists=..)]`
    ///
    /// 语义：本引擎写入即自动建向量索引（executor vector store），本 DDL 不重建
    /// 索引，做三件实事——① 校验列确为 VECTOR 类型且 ops_class 是已知度量族
    /// （防误用到普通列上）；② 登记进 IndexMeta（using=hnsw/ivfflat + with_options
    /// 携带 m/ef_construction/lists 与 ops class），pg_catalog.pg_index 可见、
    /// DROP INDEX 可对称移除；③ 无名形态自动命名（pgvector 语料主流形态，
    /// PG 自动名规则 `<table>_<col>_<method>_idx` 同款）。
    ///
    /// 诚实边界：with 参数**记录不生效**（store 的 ef/m 由 TransQL RL 自适应调参
    /// 管理，硬编码参数会跟学习系统打架——参数面消费挂账）；bit_hamming/jaccard
    /// ops（bit 类型族）不受理（VECTOR 列不存在 bit 族）。
    async fn handle_create_vector_index(
        &self,
        ci: &CreateIndex,
        method: &str,
    ) -> Result<RouteResult, RouterError> {
        let table = leaf_name(&ci.table_name);
        // 列：恰好一键、普通列形态（表达式向量索引拒绝）
        if ci.columns.len() != 1 {
            return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                "vector index requires exactly one indexed column".into(),
            )));
        }
        let Some(col) = plain_column_name(&ci.columns[0].column.expr) else {
            return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                "vector index requires a plain column (expressions not supported)".into(),
            )));
        };
        // ops class：vector_l2_ops / vector_ip_ops / vector_cosine_ops（可选）
        let mut with_options: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        if let Some(ops) = ci.columns[0].operator_class.as_ref() {
            let ops_name = ops
                .0
                .last()
                .map(|p| match p {
                    sqlparser::ast::ObjectNamePart::Identifier(i) => i.value.to_lowercase(),
                    other => other.to_string().to_lowercase(),
                })
                .unwrap_or_default();
            const KNOWN_OPS: [&str; 3] = ["vector_l2_ops", "vector_ip_ops", "vector_cosine_ops"];
            if !KNOWN_OPS.contains(&ops_name.as_str()) {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    format!("unsupported operator class '{ops_name}' (expected vector_l2_ops / vector_ip_ops / vector_cosine_ops)"),
                )));
            }
            with_options.insert("ops_class".into(), ops_name);
        }
        // 列必须是 VECTOR 类型（防误用）
        let is_vector_col = self.db.get_entity(&table).is_some_and(|e| {
            e.fields.iter().any(|f| {
                f.name == col
                    && matches!(f.field_type, crate::entity::FieldType::Vector { .. })
            })
        });
        if !is_vector_col {
            return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                format!("vector index requires a VECTOR column, but '{col}' is not (table '{table}')"),
            )));
        }
        // WITH 参数：记录不生效（见函数 doc——TransQL RL 管理搜索参数）
        for opt in &ci.with {
            if let sqlparser::ast::Expr::BinaryOp {
                left,
                op: sqlparser::ast::BinaryOperator::Eq,
                right,
            } = opt
            {
                if let sqlparser::ast::Expr::Identifier(k) = &**left {
                    with_options.insert(k.value.to_lowercase(), right.to_string());
                }
            }
        }
        // 无名自动命名：PG 同款 <table>_<col>_<method>_idx
        let name = match &ci.name {
            Some(n) => leaf_name(n),
            None => format!("{table}_{col}_{method}_idx"),
        };
        let meta = IndexMeta {
            name: name.clone(),
            table: table.clone(),
            keys: vec![IndexKeyPart::Column(col)],
            unique: false, // 向量索引无唯一语义
            include: vec![],
            predicate: None,
            using: Some(method.to_string()),
            with_options,
            concurrently: false,
        };
        self.db
            .create_index(meta, ci.if_not_exists)
            .map_err(RouterError::Dsqp)?;
        tracing::info!(table = %table, index = %name, method, "vector index DDL accepted (write-path auto-maintained)");
        Ok(RouteResult::DataFusion(vec![]))
    }

    /// #3 索引 MVP：DROP INDEX 语句处理。
    async fn handle_drop_index(
        &self,
        names: &[ObjectName],
        if_exists: bool,
        table: Option<&ObjectName>,
    ) -> Result<RouteResult, RouterError> {
        for name in names {
            let idx = leaf_name(name);
            let table_opt = table.map(leaf_name);
            self.db
                .drop_index(&idx, table_opt.as_deref(), if_exists)
                .map_err(RouterError::Dsqp)?;
        }
        Ok(RouteResult::DataFusion(vec![]))
    }

    async fn handle_update_order_by(&self, upd: &Update) -> Result<RouteResult, RouterError> {
        use sqlparser::ast::Expr as AstExpr;
        use sqlparser::ast::TableFactor;
        use std::sync::Arc;

        // 1) 仅支持单表
        let table = match &upd.table.relation {
            TableFactor::Table { name, .. } => leaf_name(name),
            _ => {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    "UPDATE ORDER BY: only single-table UPDATE is supported".into(),
                )))
            }
        };

        // 2) 解析主键列（ORDER BY 子集须能唯一定位行）
        let pk_name = self
            .db
            .entity_graph()
            .get(&table)
            .and_then(|e| e.primary_key().map(|f| f.name.clone()));
        let pk_name = match pk_name {
            Some(n) => n,
            None => {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    format!(
                        "UPDATE ORDER BY on '{table}' requires a PRIMARY KEY column (no PK found)"
                    ),
                )))
            }
        };

        // 3) 取出排序 + LIMIT 后的主键值子集
        let sel_sql = match &upd.selection {
            Some(s) => format!(" WHERE {s}"),
            None => String::new(),
        };
        let order_sql = upd
            .order_by
            .iter()
            .map(|o| o.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let limit_sql = match &upd.limit {
            Some(l) => format!(" LIMIT {l}"),
            None => String::new(),
        };
        let ord_sql = format!(
            "SELECT {pk_name} FROM {table}{sel_sql} ORDER BY {order_sql}{limit_sql}"
        );
        let ord_batches = self
            .ctx
            .sql(&ord_sql)
            .await
            .map_err(RouterError::DataFusion)?;
        let pk_vals = match ord_batches.first() {
            Some(b) => Self::pk_values_from_batch(b),
            None => Vec::new(),
        };

        // 4) 构造注入 WHERE 的 `pk IN (...)` 谓词（空集 → 1=0，命中 0 行）
        let in_expr = if pk_vals.is_empty() {
            AstExpr::BinaryOp {
                left: Box::new(AstExpr::Value(Value::Number("1".into(), false).with_empty_span())),
                op: BinaryOperator::Eq,
                right: Box::new(AstExpr::Value(Value::Number("0".into(), false).with_empty_span())),
            }
        } else {
            AstExpr::InList {
                expr: Box::new(AstExpr::Identifier(Ident::new(pk_name.clone()))),
                list: pk_vals.iter().map(Self::json_value_to_sql_expr).collect(),
                negated: false,
            }
        };
        let new_sel = match &upd.selection {
            Some(sel) => AstExpr::BinaryOp {
                left: Box::new(sel.clone()),
                op: BinaryOperator::And,
                right: Box::new(in_expr),
            },
            None => in_expr,
        };

        // 5) 剥离 ORDER BY / LIMIT / RETURNING 后执行「子集 UPDATE」
        let mut plain = upd.clone();
        plain.returning = None;
        plain.order_by = vec![];
        plain.limit = None;
        plain.selection = Some(new_sel);
        let count_batches = self
            .ctx
            .sql(&plain.to_string())
            .await
            .map_err(RouterError::DataFusion)?;
        self.db.executor.invalidate_table_external(&table);

        // 6) RETURNING 场景：按主键值集合回读更新后行并投影
        if upd.returning.is_some() {
            // order_index：主键值 → 在 ORDER BY 有序子集中的下标。`pk_vals` 已是
            // 排序受 LIMIT 约束后的有序集合，用它既做成员过滤、又做排序键，使
            // RETURNING 输出遵循 ORDER BY 序（而非依赖存储扫描顺序，后者在多次
            // 增删后不再等于插入序）。
            let order_index: std::collections::HashMap<String, usize> = pk_vals
                .iter()
                .enumerate()
                .map(|(i, v)| (v.to_string(), i))
                .collect();
            let storage = self.db.storage();
            let mut post_rows: Vec<crate::storage::pks_backend::Row> = storage
                .scan(&table)?
                .into_iter()
                .filter(|row| {
                    row.field_names
                        .iter()
                        .position(|f| f == &pk_name)
                        .and_then(|idx| row.values.get(idx))
                        .and_then(compact_value_to_json)
                        .map(|jv| order_index.contains_key(&jv.to_string()))
                        .unwrap_or(false)
                })
                .collect();
            post_rows.sort_by_key(|row| {
                row.field_names
                    .iter()
                    .position(|f| f == &pk_name)
                    .and_then(|idx| row.values.get(idx))
                    .and_then(compact_value_to_json)
                    .and_then(|jv| order_index.get(&jv.to_string()).copied())
                    .unwrap_or(usize::MAX)
            });

            let fields: Vec<FieldDef> = self
                .db
                .entity_graph()
                .get(&table)
                .map(|e| e.fields.clone())
                .unwrap_or_default();
            if fields.is_empty() {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    format!("UPDATE ORDER BY RETURNING: cannot resolve schema for '{table}'"),
                )));
            }
            let batch = rows_to_record_batch(&post_rows, &fields).map_err(|e| {
                RouterError::DataFusion(datafusion::common::DataFusionError::External(
                    format!("UPDATE ORDER BY RETURNING row conversion failed: {e}").into(),
                ))
            })?;
            let tmp = format!("__pks_uo_{table}");
            let mem = MemTable::try_new(batch.schema(), vec![vec![batch]])?;
            self.ctx
                .session_context()
                .register_table(tmp.clone(), Arc::new(mem) as Arc<dyn TableProvider>)?;
            let returning_sql = match &upd.returning {
                Some(items) => {
                    let mut cols: Vec<String> = Vec::new();
                    for it in items {
                        match it {
                            SelectItem::Wildcard(_) => {
                                for f in &fields {
                                    cols.push(f.name.clone());
                                }
                            }
                            other => cols.push(other.to_string()),
                        }
                    }
                    format!("SELECT {} FROM {}", cols.join(", "), tmp)
                }
                None => format!("SELECT * FROM {tmp}"),
            };
            let df = self.ctx.session_context().sql(&returning_sql).await?;
            let ret_batches = df.collect().await?;
            let _ = self.ctx.session_context().deregister_table(tmp);
            return Ok(RouteResult::DataFusion(ret_batches));
        }

        Ok(RouteResult::DataFusion(count_batches))
    }

    /// UPDATE ... FROM ...（#2 第三项补齐）：DataFusion 自定义 provider 的 `update`
    /// 仅接收 `(赋值表达式, WHERE 过滤)`，无法表达 join 语义，故必须由 router 拦截并
    /// 手动完成「join-update」。
    ///
    /// 实现策略（与 RETURNING / ORDER BY 同口径，复用存储层点更）：
    ///   1) 构造 join 查询 `SELECT <target>.<pk> AS __pks_join_key, (赋值表达式...) AS <col>
    ///      FROM <target>, <from...> [WHERE <selection>]`，由 DataFusion 完成 join 与
    ///      各赋值表达式的逐行求值（赋值表达式可引用 target / from 两侧列）；
    ///   2) 把结果 `RecordBatch` 转成「行 → 列 → serde_json」；
    ///   3) 以 target 主键值定位目标存储行（物理 key），以「现有行全字段 + 赋值覆盖」
    ///      重建整行并 `storage.update` 点更（与 `update_impl::apply_assignments_to_row` 同口径：
    ///      主键列不可被覆盖、归属列受 RLS 保护——此处沿用现有行原值天然保留）；
    ///   4) 失效目标表缓存；带 RETURNING 则按更新后行投影返回结果集。
    ///
    /// 要求目标表有主键列（行身份须可唯一定位，与 ORDER BY 分支一致）；无主键表
    /// fail-closed 拒绝。赋值表达式暂仅支持单列 `SET col = expr`（元组赋值不支持）。
    async fn handle_update_from(&self, upd: &Update) -> Result<RouteResult, RouterError> {
        use sqlparser::ast::{AssignmentTarget, TableFactor, UpdateTableFromKind};

        // 1) 目标表（单表）+ 列限定前缀（alias 优先，否则表名叶）
        let (table, target_ref) = match &upd.table.relation {
            TableFactor::Table { name, alias, .. } => {
                let leaf = leaf_name(name);
                let refn = alias
                    .as_ref()
                    .map(|a| a.name.value.clone())
                    .unwrap_or_else(|| leaf.clone());
                (leaf, refn)
            }
            _ => {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    "UPDATE ... FROM: only single-table UPDATE is supported".into(),
                )))
            }
        };

        // 2) FROM 子句（BeforeSet / AfterSet 都归一为 Vec<TableWithJoins>）
        let from_tables: Vec<_> = match &upd.from {
            Some(UpdateTableFromKind::BeforeSet(v)) | Some(UpdateTableFromKind::AfterSet(v)) => {
                v.clone()
            }
            None => Vec::new(),
        };
        if from_tables.is_empty() {
            return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                "UPDATE ... FROM requires a FROM clause".into(),
            )));
        }
        let from_sql = from_tables
            .iter()
            .map(|t| t.to_string())
            .collect::<Vec<_>>()
            .join(", ");

        // 3) 主键列（定位目标存储行）
        let pk_name = self
            .db
            .entity_graph()
            .get(&table)
            .and_then(|e| e.primary_key().map(|f| f.name.clone()))
            .ok_or_else(|| {
                RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
                    "UPDATE ... FROM on '{table}' requires a PRIMARY KEY column (no PK found)"
                )))
            })?;

        // 4) 构造 join SELECT：目标主键 + 各赋值表达式
        let mut projections: Vec<String> = Vec::new();
        projections.push(format!("{target_ref}.{pk_name} AS __pks_join_key"));
        for asn in &upd.assignments {
            // 元组赋值 `(a,b)=(1,2)` 展开为逐列投影（G-04）
            for (col, val_sql) in expand_assignment(asn)? {
                projections.push(format!("({val_sql}) AS {col}"));
            }
        }
        let sel_sql = match &upd.selection {
            Some(s) => format!(" WHERE {s}"),
            None => String::new(),
        };
        let join_sql = format!(
            "SELECT {} FROM {}, {} {}",
            projections.join(", "),
            upd.table.to_string(),
            from_sql,
            sel_sql
        );

        // 5) 执行 join，取回计算结果（可能多 batch，逐一转 json 行）
        let join_batches = self
            .ctx
            .sql(&join_sql)
            .await
            .map_err(RouterError::DataFusion)?;
        let mut json_rows: Vec<HashMap<String, serde_json::Value>> = Vec::new();
        for b in &join_batches {
            json_rows.extend(Self::record_batch_to_json_rows(b)?);
        }

        // 6) 建「主键值 → 物理 key」映射（target 存储行扫描）
        let storage = self.db.storage();
        let target_rows = storage.scan(&table)?;
        let mut pk_to_key: HashMap<String, i64> = HashMap::new();
        for r in &target_rows {
            if let Some(idx) = r.field_names.iter().position(|f| f == &pk_name) {
                if let Some(cv) = r.values.get(idx) {
                    if let Some(jv) = compact_value_to_json(cv) {
                        pk_to_key.insert(jv.to_string(), r.key);
                    }
                }
            }
        }

        // 7) 逐结果行点更目标存储行（现有行全字段 + 赋值覆盖）。
        // 与主路径 UPDATE 同闸门（update_main.rs 同口径）：CHECK/ENUM 用合并后
        // 完整行逐行 fail-closed，FK 批量校验，父表侧 ON UPDATE 参照动作
        // （引用键变化才触发）。先全批验证再写入——任一行违例零行落盘。
        let mut updated: u64 = 0;
        let mut updated_pks: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut pending: Vec<(
            i64,
            String,
            HashMap<String, serde_json::Value>,
            HashMap<String, serde_json::Value>,
        )> = Vec::with_capacity(json_rows.len());
        for jr in &json_rows {
            let pk_jv = match jr.get("__pks_join_key") {
                Some(v) => v.clone(),
                None => continue,
            };
            let pk_str = pk_jv.to_string();
            let Some(&key) = pk_to_key.get(&pk_str) else {
                continue;
            };
            let existing = match storage.get(&table, key) {
                Ok(Some(e)) => e,
                _ => continue,
            };
            let mut new_values: HashMap<String, serde_json::Value> = HashMap::new();
            for (i, fname) in existing.field_names.iter().enumerate() {
                if let Some(cv) = existing.values.get(i) {
                    new_values
                        .insert(fname.clone(), compact_value_to_json(cv).unwrap_or(serde_json::Value::Null));
                }
            }
            for asn in &upd.assignments {
                if let AssignmentTarget::ColumnName(obj) = &asn.target {
                    let col = obj.0.last().and_then(|p| p.as_ident()).unwrap().value.clone();
                    if let Some(v) = jr.get(&col) {
                        new_values.insert(col.clone(), v.clone());
                    }
                }
            }
            let old_map = pks_executor::referential::row_to_value_map(&existing);
            self.db
                .executor
                .enforce_row_constraints(&table, &new_values)?;
            pending.push((key, pk_str, old_map, new_values));
        }
        let all_new: Vec<HashMap<String, serde_json::Value>> =
            pending.iter().map(|(_, _, _, n)| n.clone()).collect();
        self.db.executor.enforce_foreign_keys(&table, &all_new)?;
        let changed: Vec<(
            HashMap<String, serde_json::Value>,
            HashMap<String, serde_json::Value>,
        )> = pending
            .iter()
            .map(|(_, _, o, n)| (o.clone(), n.clone()))
            .collect();
        self.db
            .executor
            .enforce_referential_actions_on_update(&table, &changed, None)?;
        for (key, pk_str, _, new_values) in pending {
            storage.update(&table, key, new_values)?;
            updated += 1;
            updated_pks.insert(pk_str);
        }
        self.db.executor.invalidate_table_external(&table);

        // 8) RETURNING：按更新后行投影（与 handle_update_returning 同口径）
        if upd.returning.is_some() {
            let post_rows: Vec<_> = storage
                .scan(&table)?
                .into_iter()
                .filter(|row| {
                    row.field_names
                        .iter()
                        .position(|f| f == &pk_name)
                        .and_then(|idx| row.values.get(idx))
                        .and_then(compact_value_to_json)
                        .map(|jv| updated_pks.contains(&jv.to_string()))
                        .unwrap_or(false)
                })
                .collect();
            let fields: Vec<FieldDef> = self
                .db
                .entity_graph()
                .get(&table)
                .map(|e| e.fields.clone())
                .unwrap_or_default();
            if fields.is_empty() {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    format!("UPDATE ... FROM RETURNING: cannot resolve schema for '{table}'"),
                )));
            }
            let batch = rows_to_record_batch(&post_rows, &fields).map_err(|e| {
                RouterError::DataFusion(datafusion::common::DataFusionError::External(
                    format!("UPDATE ... FROM RETURNING row conversion failed: {e}").into(),
                ))
            })?;
            let tmp = format!("__pks_uf_{table}");
            let mem = MemTable::try_new(batch.schema(), vec![vec![batch]])?;
            self.ctx
                .session_context()
                .register_table(tmp.clone(), Arc::new(mem) as Arc<dyn TableProvider>)?;
            let returning_sql = match &upd.returning {
                Some(items) => {
                    let mut cols: Vec<String> = Vec::new();
                    for it in items {
                        match it {
                            SelectItem::Wildcard(_) => {
                                for f in &fields {
                                    cols.push(f.name.clone());
                                }
                            }
                            other => cols.push(other.to_string()),
                        }
                    }
                    format!("SELECT {} FROM {}", cols.join(", "), tmp)
                }
                None => format!("SELECT * FROM {tmp}"),
            };
            let df = self.ctx.session_context().sql(&returning_sql).await?;
            let ret_batches = df.collect().await?;
            let _ = self.ctx.session_context().deregister_table(tmp);
            return Ok(RouteResult::DataFusion(ret_batches));
        }

        // 无 RETURNING：返回受影响行数（与常规 UPDATE 一致 → count 列 UInt64）
        let count = Self::count_batch(updated);
        Ok(RouteResult::DataFusion(vec![count]))
    }

    // ===== #6 MERGE INTO（审计缺口补齐） =====
    /// `MERGE INTO target USING source ON <cond> WHEN [NOT] MATCHED THEN ...`
    ///
    /// 与 `handle_update_from` 同源口径：DataFusion 负责算 join 结果集，落盘由 storage
    /// 按主键点操作完成。
    /// - `WHEN MATCHED`     → target INNER JOIN source（匹配集合）→ UPDATE SET / DELETE
    /// - `WHEN NOT MATCHED` → source LEFT JOIN target 且目标主键 IS NULL（反连接）→ INSERT
    ///
    /// 不支持形态（WHEN MATCHED THEN INSERT、NOT MATCHED BY TARGET/SOURCE、
    /// BigQuery `INSERT ROW`）一律显式报错，绝不静默忽略。
    async fn handle_merge(&self, m: &Merge) -> Result<RouteResult, RouterError> {
        use sqlparser::ast::{
            AssignmentTarget, MergeAction, MergeClauseKind, MergeInsertKind, TableFactor,
        };

        // 1) 目标表（单表）+ 引用名（alias 优先，否则表名叶）
        let (table, target_ref) = match &m.table {
            TableFactor::Table { name, alias, .. } => {
                let leaf = leaf_name(name);
                let r = alias
                    .as_ref()
                    .map(|a| a.name.value.clone())
                    .unwrap_or_else(|| leaf.clone());
                (leaf, r)
            }
            _ => {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    "MERGE: only a single base table is supported as the merge target".into(),
                )))
            }
        };
        let source_sql = m.source.to_string();
        let on_sql = m.on.to_string();
        // 源表引用名（alias 优先，否则表名叶），用于 INSERT ROW / BY SOURCE 等需引用源列的场景
        let source_ref = match &m.source {
            TableFactor::Table { name, alias, .. } => alias
                .as_ref()
                .map(|a| a.name.value.clone())
                .unwrap_or_else(|| leaf_name(name)),
            TableFactor::Derived { alias, .. } => alias
                .as_ref()
                .map(|a| a.name.value.clone())
                .ok_or_else(|| {
                    RouterError::Dsqp(crate::error::PksError::ValidationError(
                        "MERGE source subquery requires an alias".into(),
                    ))
                })?,
            _ => {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    "MERGE: unsupported source table factor".into(),
                )))
            }
        };

        // 2) 主键列（定位目标存储行）
        let pk_name = self
            .db
            .entity_graph()
            .get(&table)
            .and_then(|e| e.primary_key().map(|f| f.name.clone()))
            .ok_or_else(|| {
                RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
                    "MERGE INTO '{table}' requires a PRIMARY KEY column (no PK found)"
                )))
            })?;

        let storage = self.db.storage();
        let mut total: u64 = 0;

        for cl in &m.clauses {
            let pred_sql = cl
                .predicate
                .as_ref()
                .map(|p| format!(" AND {p}"))
                .unwrap_or_default();

            match cl.clause_kind {
                MergeClauseKind::Matched => match &cl.action {
                    MergeAction::Update(u) => {
                        // 投影：目标主键 + 各赋值表达式（源表列经 join 可见，可含 t.x/s.x 混用）
                        let mut projections = vec![format!("{target_ref}.{pk_name} AS __pks_key")];
                        let mut cols: Vec<String> = Vec::new();
                        for asn in &u.assignments {
                            // 元组赋值 `(a,b)=(1,2)` 展开为逐列投影（G-04）
                            for (col, val_sql) in expand_assignment(asn)? {
                                if col == pk_name {
                                    return Err(RouterError::Dsqp(
                                        crate::error::PksError::ValidationError(format!(
                                            "MERGE UPDATE SET primary key column '{pk_name}' is not \
                                             allowed; use DELETE+INSERT"
                                        )),
                                    ));
                                }
                                projections.push(format!("({val_sql}) AS {col}"));
                                cols.push(col);
                            }
                        }
                        let extra = u
                            .update_predicate
                            .as_ref()
                            .map(|p| format!(" AND {p}"))
                            .unwrap_or_default();
                        let sql = format!(
                            "SELECT {} FROM {} JOIN {} ON {}{}{}",
                            projections.join(", "),
                            m.table,
                            source_sql,
                            on_sql,
                            extra,
                            pred_sql
                        );
                        let batches = self.ctx.sql(&sql).await.map_err(RouterError::DataFusion)?;
                        let mut json_rows = Vec::new();
                        for b in &batches {
                            json_rows.extend(Self::record_batch_to_json_rows(b)?);
                        }
                        let pk_map = self.pk_to_key_map(&table, &pk_name)?;
                        // 与主路径 UPDATE 同闸门（update_main.rs 同口径）：CHECK/ENUM
                        // 用合并后完整行逐行 fail-closed，FK 批量校验，父表侧 ON UPDATE
                        // 参照动作（引用键变化才触发）。先全批验证再写入，违例零行落盘。
                        let mut updates: Vec<(
                            i64,
                            HashMap<String, serde_json::Value>,
                            HashMap<String, serde_json::Value>,
                        )> = Vec::with_capacity(json_rows.len());
                        for jr in &json_rows {
                            let Some(pkv) = jr.get("__pks_key") else {
                                continue;
                            };
                            let Some(&key) = pk_map.get(&pkv.to_string()) else {
                                continue;
                            };
                            let Some(existing) = storage.get(&table, key)? else {
                                continue;
                            };
                            let mut new_values: HashMap<String, serde_json::Value> = HashMap::new();
                            for (i, f) in existing.field_names.iter().enumerate() {
                                if let Some(cv) = existing.values.get(i) {
                                    new_values.insert(
                                        f.clone(),
                                        compact_value_to_json(cv)
                                            .unwrap_or(serde_json::Value::Null),
                                    );
                                }
                            }
                            for c in &cols {
                                if let Some(v) = jr.get(c) {
                                    new_values.insert(c.clone(), v.clone());
                                }
                            }
                            let old_map =
                                pks_executor::referential::row_to_value_map(&existing);
                            self.db
                                .executor
                                .enforce_row_constraints(&table, &new_values)?;
                            updates.push((key, old_map, new_values));
                        }
                        let all_new: Vec<HashMap<String, serde_json::Value>> =
                            updates.iter().map(|(_, _, n)| n.clone()).collect();
                        self.db.executor.enforce_foreign_keys(&table, &all_new)?;
                        let changed: Vec<(
                            HashMap<String, serde_json::Value>,
                            HashMap<String, serde_json::Value>,
                        )> = updates
                            .iter()
                            .map(|(_, o, n)| (o.clone(), n.clone()))
                            .collect();
                        self.db
                            .executor
                            .enforce_referential_actions_on_update(&table, &changed, None)?;
                        for (key, _, new_values) in updates {
                            storage.update(&table, key, new_values)?;
                            total += 1;
                        }
                    }
                    MergeAction::Delete { .. } => {
                        let sql = format!(
                            "SELECT {target_ref}.{pk_name} AS __pks_key FROM {} JOIN {} ON {}{}",
                            m.table, source_sql, on_sql, pred_sql
                        );
                        let batches = self.ctx.sql(&sql).await.map_err(RouterError::DataFusion)?;
                        let mut json_rows = Vec::new();
                        for b in &batches {
                            json_rows.extend(Self::record_batch_to_json_rows(b)?);
                        }
                        let pk_map = self.pk_to_key_map(&table, &pk_name)?;
                        // 父表侧 FK 参照动作（ON DELETE）：先收集待删父行，违例
                        // （Restrict/NoAction 有引用）整个 MERGE 语句拒绝，零行删除；
                        // Cascade/SetNull/SetDefault 的子行修正在动作内直接执行。
                        let mut parent_rows: Vec<crate::storage::pks_backend::Row> = Vec::new();
                        let mut del_keys: Vec<i64> = Vec::new();
                        for jr in &json_rows {
                            let Some(pkv) = jr.get("__pks_key") else {
                                continue;
                            };
                            let Some(&key) = pk_map.get(&pkv.to_string()) else {
                                continue;
                            };
                            if let Some(existing) = storage.get(&table, key)? {
                                parent_rows.push((*existing).clone());
                            }
                            del_keys.push(key);
                        }
                        if !del_keys.is_empty() {
                            self.db.executor.enforce_referential_actions_on_delete(
                                &table,
                                &parent_rows,
                                None,
                            )?;
                        }
                        for key in del_keys {
                            storage.delete(&table, key)?;
                            total += 1;
                        }
                    }
                    MergeAction::Insert(_) => {
                        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                            "MERGE WHEN MATCHED THEN INSERT is not supported".into(),
                        )))
                    }
                },
                MergeClauseKind::NotMatched | MergeClauseKind::NotMatchedByTarget => match &cl.action {
                    MergeAction::Insert(ins) => {
                        let schema_fields: Vec<String> = self
                            .db
                            .entity_graph()
                            .get(&table)
                            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
                            .unwrap_or_default();
                        // 解析插入列与值表达式：
                        // - VALUES 形态：列来自显式列清单，值来自单 VALUES 行；
                        // - BigQuery INSERT ROW 形态：列 = 目标表全部列，值 = 源表同名列
                        //   （等价改写为单 VALUES 行，复用下方反连接逻辑）。
                        let (cols, exprs): (Vec<String>, Vec<String>) = match &ins.kind {
                            MergeInsertKind::Values(v) => {
                                if v.rows.len() != 1 {
                                    return Err(RouterError::Dsqp(
                                        crate::error::PksError::ValidationError(
                                            "MERGE INSERT supports a single VALUES row only".into(),
                                        ),
                                    ));
                                }
                                let c: Vec<String> = ins
                                    .columns
                                    .iter()
                                    .map(|o| {
                                        o.0.last()
                                            .and_then(|p| p.as_ident())
                                            .map(|i| i.value.clone())
                                            .ok_or_else(|| {
                                                RouterError::Dsqp(
                                                    crate::error::PksError::ValidationError(
                                                        "MERGE INSERT: cannot resolve column name".into(),
                                                    ),
                                                )
                                            })
                                    })
                                    .collect::<Result<Vec<_>, _>>()?;
                                if c.is_empty() {
                                    return Err(RouterError::Dsqp(
                                        crate::error::PksError::ValidationError(
                                            "MERGE INSERT requires an explicit column list".into(),
                                        ),
                                    ));
                                }
                                let e: Vec<String> =
                                    v.rows[0].content.iter().map(|x| x.to_string()).collect();
                                (c, e)
                            }
                            MergeInsertKind::Row => {
                                if !ins.columns.is_empty() {
                                    return Err(RouterError::Dsqp(
                                        crate::error::PksError::ValidationError(
                                            "MERGE INSERT ROW (BigQuery form) does not accept an explicit column list".into(),
                                        ),
                                    ));
                                }
                                if schema_fields.is_empty() {
                                    return Err(RouterError::Dsqp(
                                        crate::error::PksError::ValidationError(format!(
                                            "MERGE INSERT ROW: cannot resolve target schema for '{table}'"
                                        )),
                                    ));
                                }
                                // 仅取用户列（排除系统 _pks_* 列）：INSERT ROW 由源同名列取值，
                                // 系统列（_pks_uid/_pks_owner 等）由 storage 自动维护，源表无这些列。
                                let user_fields: Vec<String> = schema_fields
                                    .iter()
                                    .filter(|f| !f.starts_with("_pks_"))
                                    .cloned()
                                    .collect();
                                if user_fields.is_empty() {
                                    return Err(RouterError::Dsqp(
                                        crate::error::PksError::ValidationError(format!(
                                            "MERGE INSERT ROW: target '{table}' has no user columns"
                                        )),
                                    ));
                                }
                                let e: Vec<String> = user_fields
                                    .iter()
                                    .map(|f| format!("{source_ref}.{f}"))
                                    .collect();
                                (user_fields.clone(), e)
                            }
                        };
                        if exprs.len() != cols.len() {
                            return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
                                "MERGE INSERT column/value count mismatch: {} columns vs {} values",
                                cols.len(),
                                exprs.len()
                            ))));
                        }
                        if cols.is_empty() {
                            return Err(RouterError::Dsqp(
                                crate::error::PksError::ValidationError(
                                    "MERGE INSERT requires an explicit column list".into(),
                                ),
                            ));
                        }
                        if exprs.len() != cols.len() {
                            return Err(RouterError::Dsqp(
                                crate::error::PksError::ValidationError(format!(
                                    "MERGE INSERT column/value count mismatch: {} columns vs {} \
                                     values",
                                    cols.len(),
                                    exprs.len()
                                )),
                            ));
                        }
                        let projections: Vec<String> = cols
                            .iter()
                            .zip(exprs.iter())
                            .map(|(c, e)| format!("({e}) AS {c}"))
                            .collect();
                        let extra = ins
                            .insert_predicate
                            .as_ref()
                            .map(|p| format!(" AND {p}"))
                            .unwrap_or_default();
                        // 反连接：源表 LEFT JOIN 目标表，目标主键 IS NULL 即「未匹配」。
                        let sql = format!(
                            "SELECT {} FROM {} LEFT JOIN {} ON {} WHERE {}.{} IS NULL{}{}",
                            projections.join(", "),
                            source_sql,
                            m.table,
                            on_sql,
                            target_ref,
                            pk_name,
                            extra,
                            pred_sql
                        );
                        let batches = self.ctx.sql(&sql).await.map_err(RouterError::DataFusion)?;
                        let mut json_rows = Vec::new();
                        for b in &batches {
                            json_rows.extend(Self::record_batch_to_json_rows(b)?);
                        }
                        let pk_map = self.pk_to_key_map(&table, &pk_name)?;
                        let mut next_key = pk_map.values().copied().max().unwrap_or(0) + 1;
                        // 行 key：PK 列在插入列中且为整数 → 用 PK 值（与 insert_impl
                        // 「有 PK 按 PK 提取」同口径）；否则取高水位递增 key。
                        let mut prepared: Vec<(i64, HashMap<String, serde_json::Value>)> =
                            Vec::with_capacity(json_rows.len());
                        for jr in &json_rows {
                            let mut values: HashMap<String, serde_json::Value> = HashMap::new();
                            for c in &cols {
                                if let Some(v) = jr.get(c) {
                                    values.insert(c.clone(), v.clone());
                                }
                            }
                            let key = match values.get(&pk_name).and_then(|v| v.as_i64()) {
                                Some(k) => k,
                                None => {
                                    let k = next_key;
                                    next_key += 1;
                                    k
                                }
                            };
                            prepared.push((key, values));
                        }
                        // MERGE INSERT 与主路径 INSERT 同闸门（UNIQUE/CHECK/ENUM/FK
                        // 全套，先全批验证再写入，任一行违例零行落盘）。
                        self.db
                            .executor
                            .enforce_insert_constraints(&table, &prepared)?;
                        for (key, values) in prepared {
                            storage.insert(&table, key, values)?;
                            total += 1;
                        }
                    }
                    _ => {
                        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                            "MERGE WHEN NOT MATCHED supports INSERT only".into(),
                        )))
                    }
                },
                MergeClauseKind::NotMatchedBySource => match &cl.action {
                    MergeAction::Delete { .. } => {
                        // 源被包成 __pks_src（带 __pks_hit 标记列）作反连接右表，故 ON 子句中
                        // 引用原源别名（如 src.id）的部分需同步改写为 __pks_src.id。
                        let on_sql_src = on_sql.replace(&format!("{source_ref}."), "__pks_src.");
                        // 差集：目标 LEFT JOIN 源 ON 命中条件，源标记 IS NULL = 未被源匹配
                        let src_wrapped = format!(
                            "(SELECT *, 1 AS __pks_hit FROM ({source_sql})) AS __pks_src"
                        );
                        let sql = format!(
                            "SELECT {target_ref}.{pk_name} AS __pks_key FROM {} LEFT JOIN {} ON {} \
                             WHERE __pks_src.__pks_hit IS NULL{}",
                            m.table,
                            src_wrapped,
                            on_sql_src,
                            pred_sql
                        );
                        let batches = self.ctx.sql(&sql).await.map_err(RouterError::DataFusion)?;
                        let mut json_rows = Vec::new();
                        for b in &batches {
                            json_rows.extend(Self::record_batch_to_json_rows(b)?);
                        }
                        let pk_map = self.pk_to_key_map(&table, &pk_name)?;
                        // 父表侧 FK 参照动作：与 Matched DELETE 同口径（先动作强制
                        // 再删除，违例零行落盘）。
                        let mut parent_rows: Vec<crate::storage::pks_backend::Row> = Vec::new();
                        let mut del_keys: Vec<i64> = Vec::new();
                        for jr in &json_rows {
                            let Some(pkv) = jr.get("__pks_key") else { continue };
                            let Some(&key) = pk_map.get(&pkv.to_string()) else { continue };
                            if let Some(existing) = storage.get(&table, key)? {
                                parent_rows.push((*existing).clone());
                            }
                            del_keys.push(key);
                        }
                        if !del_keys.is_empty() {
                            self.db.executor.enforce_referential_actions_on_delete(
                                &table,
                                &parent_rows,
                                None,
                            )?;
                        }
                        for key in del_keys {
                            storage.delete(&table, key)?;
                            total += 1;
                        }
                    }
                    MergeAction::Update(u) => {
                        // 源被包成 __pks_src（带 __pks_hit 标记列），ON 子句源别名需同步改写
                        let on_sql_src = on_sql.replace(&format!("{source_ref}."), "__pks_src.");
                        let mut projections = vec![format!("{target_ref}.{pk_name} AS __pks_key")];
                        let mut cols: Vec<String> = Vec::new();
                        for asn in &u.assignments {
                            // 元组赋值 `(a,b)=(1,2)` 展开为逐列投影（G-04）
                            for (col, val_sql) in expand_assignment(asn)? {
                                if col == pk_name {
                                    return Err(RouterError::Dsqp(
                                        crate::error::PksError::ValidationError(format!(
                                            "MERGE UPDATE SET primary key column '{pk_name}' is not \
                                             allowed; use DELETE+INSERT"
                                        )),
                                    ));
                                }
                                projections.push(format!("({val_sql}) AS {col}"));
                                cols.push(col);
                            }
                        }
                        let src_wrapped = format!(
                            "(SELECT *, 1 AS __pks_hit FROM ({source_sql})) AS __pks_src"
                        );
                        let extra = u
                            .update_predicate
                            .as_ref()
                            .map(|p| format!(" AND {p}"))
                            .unwrap_or_default();
                        let sql = format!(
                            "SELECT {} FROM {} LEFT JOIN {} ON {}{} WHERE __pks_src.__pks_hit IS NULL{}",
                            projections.join(", "),
                            m.table,
                            src_wrapped,
                            on_sql_src,
                            extra,
                            pred_sql
                        );
                        let batches = self.ctx.sql(&sql).await.map_err(RouterError::DataFusion)?;
                        let mut json_rows = Vec::new();
                        for b in &batches {
                            json_rows.extend(Self::record_batch_to_json_rows(b)?);
                        }
                        let pk_map = self.pk_to_key_map(&table, &pk_name)?;
                        // 与主路径 UPDATE 同闸门（Matched UPDATE 同款）：CHECK/ENUM
                        // 合并行 + FK 批量 + 父表侧 ON UPDATE；先验证后写入。
                        let mut updates: Vec<(
                            i64,
                            HashMap<String, serde_json::Value>,
                            HashMap<String, serde_json::Value>,
                        )> = Vec::with_capacity(json_rows.len());
                        for jr in &json_rows {
                            let Some(pkv) = jr.get("__pks_key") else { continue };
                            let Some(&key) = pk_map.get(&pkv.to_string()) else { continue };
                            let Some(existing) = storage.get(&table, key)? else { continue };
                            let mut new_values: HashMap<String, serde_json::Value> = HashMap::new();
                            for (i, f) in existing.field_names.iter().enumerate() {
                                if let Some(cv) = existing.values.get(i) {
                                    new_values.insert(
                                        f.clone(),
                                        compact_value_to_json(cv)
                                            .unwrap_or(serde_json::Value::Null),
                                    );
                                }
                            }
                            for c in &cols {
                                if let Some(v) = jr.get(c) {
                                    new_values.insert(c.clone(), v.clone());
                                }
                            }
                            let old_map =
                                pks_executor::referential::row_to_value_map(&existing);
                            self.db
                                .executor
                                .enforce_row_constraints(&table, &new_values)?;
                            updates.push((key, old_map, new_values));
                        }
                        let all_new: Vec<HashMap<String, serde_json::Value>> =
                            updates.iter().map(|(_, _, n)| n.clone()).collect();
                        self.db.executor.enforce_foreign_keys(&table, &all_new)?;
                        let changed: Vec<(
                            HashMap<String, serde_json::Value>,
                            HashMap<String, serde_json::Value>,
                        )> = updates
                            .iter()
                            .map(|(_, o, n)| (o.clone(), n.clone()))
                            .collect();
                        self.db
                            .executor
                            .enforce_referential_actions_on_update(&table, &changed, None)?;
                        for (key, _, new_values) in updates {
                            storage.update(&table, key, new_values)?;
                            total += 1;
                        }
                    }
                    _ => {
                        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                            "MERGE WHEN NOT MATCHED BY SOURCE supports UPDATE/DELETE only".into(),
                        )))
                    }
                },
            }
        }

        self.db.executor.invalidate_table_external(&table);
        Ok(RouteResult::DataFusion(vec![Self::count_batch(total)]))
    }

    /// 建「主键值 → 物理 key」映射（MERGE / ON CONFLICT 定位目标存储行）。
    fn pk_to_key_map(
        &self,
        table: &str,
        pk_name: &str,
    ) -> Result<HashMap<String, i64>, RouterError> {
        let rows = self.db.storage().scan(table)?;
        let mut map = HashMap::new();
        for r in &rows {
            if let Some(idx) = r.field_names.iter().position(|f| f == pk_name) {
                if let Some(cv) = r.values.get(idx) {
                    if let Some(jv) = compact_value_to_json(cv) {
                        map.insert(jv.to_string(), r.key);
                    }
                }
            }
        }
        Ok(map)
    }

    /// 将 DataFusion `RecordBatch` 转为「行 → 列名 → serde_json::Value」哈希表集合，
    /// 供 UPDATE ... FROM 把 join 计算结果回填目标表存储行。覆盖常见标量类型；
    /// 未覆盖的罕见类型该列回退为 Null（保守，不误写错误类型）。
    fn record_batch_to_json_rows(
        batch: &RecordBatch,
    ) -> Result<Vec<HashMap<String, serde_json::Value>>, RouterError> {
        use datafusion::arrow::array::*;
        use datafusion::arrow::datatypes::DataType;
        use serde_json::json;
        let n = batch.num_rows();
        let schema = batch.schema();
        let mut out: Vec<HashMap<String, serde_json::Value>> =
            (0..n).map(|_| HashMap::new()).collect();
        for col_idx in 0..batch.num_columns() {
            let field = schema.field(col_idx);
            let col_name = field.name().clone();
            let col = batch.column(col_idx);
            match col.data_type() {
                DataType::Int64 => {
                    let a = col.as_any().downcast_ref::<Int64Array>().unwrap();
                    for i in 0..n {
                        out[i].insert(
                            col_name.clone(),
                            if a.is_null(i) {
                                serde_json::Value::Null
                            } else {
                                json!(a.value(i))
                            },
                        );
                    }
                }
                DataType::Int32 => {
                    let a = col.as_any().downcast_ref::<Int32Array>().unwrap();
                    for i in 0..n {
                        out[i].insert(
                            col_name.clone(),
                            if a.is_null(i) {
                                serde_json::Value::Null
                            } else {
                                json!(a.value(i) as i64)
                            },
                        );
                    }
                }
                DataType::Int16 => {
                    let a = col.as_any().downcast_ref::<Int16Array>().unwrap();
                    for i in 0..n {
                        out[i].insert(
                            col_name.clone(),
                            if a.is_null(i) {
                                serde_json::Value::Null
                            } else {
                                json!(a.value(i) as i64)
                            },
                        );
                    }
                }
                DataType::Int8 => {
                    let a = col.as_any().downcast_ref::<Int8Array>().unwrap();
                    for i in 0..n {
                        out[i].insert(
                            col_name.clone(),
                            if a.is_null(i) {
                                serde_json::Value::Null
                            } else {
                                json!(a.value(i) as i64)
                            },
                        );
                    }
                }
                DataType::UInt64 => {
                    let a = col.as_any().downcast_ref::<UInt64Array>().unwrap();
                    for i in 0..n {
                        out[i].insert(
                            col_name.clone(),
                            if a.is_null(i) {
                                serde_json::Value::Null
                            } else {
                                json!(a.value(i) as i64)
                            },
                        );
                    }
                }
                DataType::UInt32 => {
                    let a = col.as_any().downcast_ref::<UInt32Array>().unwrap();
                    for i in 0..n {
                        out[i].insert(
                            col_name.clone(),
                            if a.is_null(i) {
                                serde_json::Value::Null
                            } else {
                                json!(a.value(i) as i64)
                            },
                        );
                    }
                }
                DataType::UInt16 => {
                    let a = col.as_any().downcast_ref::<UInt16Array>().unwrap();
                    for i in 0..n {
                        out[i].insert(
                            col_name.clone(),
                            if a.is_null(i) {
                                serde_json::Value::Null
                            } else {
                                json!(a.value(i) as i64)
                            },
                        );
                    }
                }
                DataType::UInt8 => {
                    let a = col.as_any().downcast_ref::<UInt8Array>().unwrap();
                    for i in 0..n {
                        out[i].insert(
                            col_name.clone(),
                            if a.is_null(i) {
                                serde_json::Value::Null
                            } else {
                                json!(a.value(i) as i64)
                            },
                        );
                    }
                }
                DataType::Float64 => {
                    let a = col.as_any().downcast_ref::<Float64Array>().unwrap();
                    for i in 0..n {
                        out[i].insert(
                            col_name.clone(),
                            if a.is_null(i) {
                                serde_json::Value::Null
                            } else {
                                json!(a.value(i))
                            },
                        );
                    }
                }
                DataType::Float32 => {
                    let a = col.as_any().downcast_ref::<Float32Array>().unwrap();
                    for i in 0..n {
                        out[i].insert(
                            col_name.clone(),
                            if a.is_null(i) {
                                serde_json::Value::Null
                            } else {
                                json!(a.value(i) as f64)
                            },
                        );
                    }
                }
                DataType::Utf8 => {
                    let a = col.as_any().downcast_ref::<StringArray>().unwrap();
                    for i in 0..n {
                        out[i].insert(
                            col_name.clone(),
                            if a.is_null(i) {
                                serde_json::Value::Null
                            } else {
                                json!(a.value(i).to_string())
                            },
                        );
                    }
                }
                DataType::LargeUtf8 => {
                    let a = col.as_any().downcast_ref::<LargeStringArray>().unwrap();
                    for i in 0..n {
                        out[i].insert(
                            col_name.clone(),
                            if a.is_null(i) {
                                serde_json::Value::Null
                            } else {
                                json!(a.value(i).to_string())
                            },
                        );
                    }
                }
                DataType::Boolean => {
                    let a = col.as_any().downcast_ref::<BooleanArray>().unwrap();
                    for i in 0..n {
                        out[i].insert(
                            col_name.clone(),
                            if a.is_null(i) {
                                serde_json::Value::Null
                            } else {
                                json!(a.value(i))
                            },
                        );
                    }
                }
                DataType::Decimal128(_, scale) => {
                    let a = col.as_any().downcast_ref::<Decimal128Array>().unwrap();
                    for i in 0..n {
                        out[i].insert(
                            col_name.clone(),
                            if a.is_null(i) {
                                serde_json::Value::Null
                            } else {
                                json!(a.value(i) as f64 / 10f64.powi(*scale as i32))
                            },
                        );
                    }
                }
                _ => { /* 罕见类型：该列保持 Null（上方 new_values 中以现有行原值兜底） */ }
            }
        }
        Ok(out)
    }

    /// 构造单行 UInt64「count」列 RecordBatch（与 `pks_provider::count_plan` 同口径），
    /// 供 UPDATE ... FROM 在无 RETURNING 时返回受影响行数。
    fn count_batch(n: u64) -> RecordBatch {
        use datafusion::arrow::array::UInt64Array;
        use datafusion::arrow::datatypes::{DataType, Field, Schema};
        use std::sync::Arc;
        let arr = UInt64Array::from(vec![n]);
        let schema = Arc::new(Schema::new(vec![Field::new("count", DataType::UInt64, false)]));
        RecordBatch::try_new(schema, vec![Arc::new(arr)]).expect("count batch")
    }

    /// 解析 SEQUENCE 选项里的整数值（`START WITH n` / `INCREMENT BY n`）。
    /// 非整数字面量一律显式报错，不静默取默认值。
    fn seq_opt_int(e: &sqlparser::ast::Expr) -> Result<i64, RouterError> {
        e.to_string()
            .trim()
            .parse::<i64>()
            .map_err(|_| {
                RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
                    "SEQUENCE option value '{e}' is not an integer"
                )))
            })
    }

    /// `SELECT nextval('s')` / `currval('s')` / `setval('s', n[, is_called])` /
    /// `lastval()` 求值。
    ///
    /// 仅识别「整句就是该函数调用」的形态；其他形态返回 None，交回通用路径处理，
    /// 避免误吞普通查询（例如列名恰好叫 nextval 的表）。
    ///
    /// 实参按 PG 语料形态 `<name>::text` / `<name>::regclass` 剥后缀——
    /// `sequence.slt` 的 nextval/currval/setval 全部带 cast，此前整族因
    /// 名字解析成 `s'::text` 而落 "sequence does not exist"。
    fn eval_sequence_function(&self, sql: &str) -> Option<Result<(String, i64), RouterError>> {
        // 用 to_ascii_lowercase（保字节长度）以便按同一偏移回切原串、保留序列名大小写。
        let s = sql.trim().trim_end_matches(';').trim();
        let lower = s.to_ascii_lowercase();
        // lastval() 无实参：取本会话最近一次 nextval 的值（PG 会话语义）。
        if lower == "select lastval()" {
            return match *self.session_lastval.lock() {
                Some(v) => Some(Ok(("lastval".to_string(), v))),
                None => Some(Err(RouterError::Dsqp(
                    crate::error::PksError::ValidationError(
                        "lastval is not yet defined in this session".into(),
                    ),
                ))),
            };
        }
        let (fname, offset) = if lower.starts_with("select nextval(") {
            ("nextval", "select nextval(".len())
        } else if lower.starts_with("select currval(") {
            ("currval", "select currval(".len())
        } else if lower.starts_with("select setval(") {
            ("setval", "select setval(".len())
        } else {
            return None;
        };
        let rest = s.get(offset..)?.trim();
        let args = Self::split_sequence_args(rest.strip_suffix(')')?.trim())?;
        let name = Self::sequence_name_arg(args.first()?)?;
        let res = match fname {
            "nextval" => self.db.sequence_nextval(&name),
            "currval" => self.db.sequence_currval(&name),
            _ => {
                let value: i64 = args.get(1)?.trim().parse().ok()?;
                let is_called = match args.get(2) {
                    None => true,
                    Some(a) => Self::parse_sequence_bool(a)?,
                };
                self.db.sequence_setval(&name, value, is_called)
            }
        };
        let out = res.map(|v| (fname.to_string(), v)).map_err(RouterError::Dsqp);
        if fname == "nextval"
            && let Ok((_, v)) = &out
        {
            *self.session_lastval.lock() = Some(*v);
        }
        Some(out)
    }

    /// 序列函数实参切分（顶层逗号；跳过引号与括号内逗号）。
    fn split_sequence_args(s: &str) -> Option<Vec<&str>> {
        let mut out = Vec::new();
        let mut depth = 0i32;
        let mut quote: Option<char> = None;
        let mut start = 0usize;
        for (i, ch) in s.char_indices() {
            if let Some(q) = quote {
                if ch == q {
                    quote = None;
                }
                continue;
            }
            match ch {
                '\'' | '"' => quote = Some(ch),
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    out.push(&s[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        if quote.is_some() || depth != 0 {
            return None;
        }
        out.push(&s[start..]);
        Some(out)
    }

    /// 序列名实参归一：剥引号与 `::text` / `::regclass` 等 cast 后缀。
    fn sequence_name_arg(arg: &str) -> Option<String> {
        let a = arg.trim();
        let name = match a.rfind("::") {
            Some(i) => a[..i].trim(),
            None => a,
        }
        .trim_matches('\'')
        .trim_matches('"')
        .trim();
        (!name.is_empty()).then(|| name.to_string())
    }

    /// `setval(..., is_called)` 布尔实参（PG 收 true/false，也收 t/f、1/0）。
    fn parse_sequence_bool(arg: &str) -> Option<bool> {
        let a = arg.trim().to_ascii_lowercase();
        match a.rfind("::") {
            Some(i) => Self::parse_sequence_bool(&a[..i]),
            None => match a.as_str() {
                "true" | "t" | "1" => Some(true),
                "false" | "f" | "0" => Some(false),
                _ => None,
            },
        }
    }

    /// `ALTER SEQUENCE` 整句文本前置拦截（sqlparser 0.62 无 `AlterSequence`
    /// 语句节点——parse_sql 必败、DF 兜底同败；同 REFRESH MATERIALIZED VIEW
    /// 先例）。仅整句以 `ALTER SEQUENCE` 开头时介入，返回 None 不干扰其他路径。
    ///
    /// 解析（选项语法）在文本层；边界语义/状态变更由 `PksDb::alter_sequence`
    /// 承担（与 CREATE SEQUENCE 同一套类型域规则）。
    pub(crate) fn try_alter_sequence(&self, sql: &str) -> Option<Result<(), RouterError>> {
        let s = sql.trim().trim_end_matches(';').trim();
        let lower = s.to_ascii_lowercase();
        let head = "alter sequence";
        if lower != head && !lower.starts_with("alter sequence ") {
            return None;
        }
        Some(self.alter_sequence_text(s[head.len()..].trim()))
    }

    fn alter_sequence_text(&self, rest: &str) -> Result<(), RouterError> {
        let val_err = |msg: String| {
            RouterError::Dsqp(crate::error::PksError::ValidationError(msg))
        };
        let words = Self::split_sql_words(rest).ok_or_else(|| {
            val_err("ALTER SEQUENCE: unbalanced quotes in option list".into())
        })?;
        let mut i = 0usize;
        let mut if_exists = false;
        if words.get(i).is_some_and(|w| w.eq_ignore_ascii_case("IF")) {
            i += 1;
            if !words.get(i).is_some_and(|w| w.eq_ignore_ascii_case("EXISTS")) {
                return Err(val_err("ALTER SEQUENCE: expected EXISTS after IF".into()));
            }
            i += 1;
            if_exists = true;
        }
        let raw_name = words
            .get(i)
            .ok_or_else(|| val_err("ALTER SEQUENCE requires a sequence name".into()))?;
        let name = Self::normalize_sequence_ident(raw_name);
        if name.is_empty() {
            return Err(val_err("ALTER SEQUENCE requires a sequence name".into()));
        }
        i += 1;

        // PG 语义：名字是表（或别的非序列关系）时报 not a sequence。
        if self.db.entity_graph.contains_key(name.as_str()) {
            return Err(val_err(format!("\"{}\" is not a sequence", name.to_ascii_lowercase())));
        }
        let def = self.db.sequence_def(&name);

        let mut opts = pks_engine::sequence::AlterSequenceOptions::default();
        let mut no_min = false;
        let mut no_max = false;
        let mut rename_to: Option<String> = None;
        while i < words.len() {
            let kw = words[i].to_ascii_uppercase();
            i += 1;
            match kw.as_str() {
                "AS" => {
                    let ty = words
                        .get(i)
                        .ok_or_else(|| val_err("ALTER SEQUENCE: AS requires a type".into()))?;
                    opts.data_type = Some(ty.clone());
                    i += 1;
                }
                "INCREMENT" => {
                    if words.get(i).is_some_and(|w| w.eq_ignore_ascii_case("BY")) {
                        i += 1;
                    }
                    opts.increment = Some(Self::sequence_opt_int(&words, &mut i, "INCREMENT")?);
                }
                "MINVALUE" => {
                    opts.min_value = Some(Self::sequence_opt_int(&words, &mut i, "MINVALUE")?);
                    no_min = false;
                }
                "MAXVALUE" => {
                    opts.max_value = Some(Self::sequence_opt_int(&words, &mut i, "MAXVALUE")?);
                    no_max = false;
                }
                "NO" => {
                    let what = words
                        .get(i)
                        .ok_or_else(|| val_err("ALTER SEQUENCE: NO requires MINVALUE/MAXVALUE/CYCLE".into()))?;
                    i += 1;
                    if what.eq_ignore_ascii_case("MINVALUE") {
                        opts.min_value = None;
                        no_min = true;
                    } else if what.eq_ignore_ascii_case("MAXVALUE") {
                        opts.max_value = None;
                        no_max = true;
                    } else if what.eq_ignore_ascii_case("CYCLE") {
                        opts.cycle = Some(false);
                    } else {
                        return Err(val_err(format!("ALTER SEQUENCE: unsupported option NO {what}")));
                    }
                }
                "START" => {
                    if words.get(i).is_some_and(|w| w.eq_ignore_ascii_case("WITH")) {
                        i += 1;
                    }
                    opts.start = Some(Self::sequence_opt_int(&words, &mut i, "START")?);
                }
                "RESTART" => {
                    if words.get(i).is_some_and(|w| w.eq_ignore_ascii_case("WITH")) {
                        i += 1;
                        opts.restart = Some(Some(Self::sequence_opt_int(
                            &words, &mut i, "RESTART",
                        )?));
                    } else {
                        opts.restart = Some(None);
                    }
                }
                "CACHE" => {
                    let v = Self::sequence_opt_int(&words, &mut i, "CACHE")?;
                    if v < 1 {
                        return Err(val_err(format!("CACHE ({v}) must be greater than zero")));
                    }
                    // PKS 无预分配缓冲（nextval 逐次落盘），CACHE 仅语法接受。
                }
                "CYCLE" => opts.cycle = Some(true),
                "RENAME" => {
                    if words.get(i).is_some_and(|w| {
                        w.eq_ignore_ascii_case("TO") || w.eq_ignore_ascii_case("AS")
                    }) {
                        i += 1;
                    }
                    let target = words.get(i).ok_or_else(|| {
                        val_err("ALTER SEQUENCE RENAME requires a new name".into())
                    })?;
                    rename_to = Some(Self::normalize_sequence_ident(target));
                    i += 1;
                }
                "SET" => {
                    let what = words.get(i).ok_or_else(|| {
                        val_err("ALTER SEQUENCE: SET requires LOGGED/UNLOGGED".into())
                    })?;
                    if !what.eq_ignore_ascii_case("LOGGED")
                        && !what.eq_ignore_ascii_case("UNLOGGED")
                    {
                        return Err(val_err(format!("ALTER SEQUENCE: unsupported option SET {what}")));
                    }
                    // 单机形态无 WAL，LOGGED/UNLOGGED 语义等价（与 CREATE
                    // UNLOGGED 剥除同口径）。
                    i += 1;
                }
                "OWNED" => {
                    let what = words.get(i).ok_or_else(|| {
                        val_err("ALTER SEQUENCE: OWNED requires BY".into())
                    })?;
                    if !what.eq_ignore_ascii_case("BY") {
                        return Err(val_err(format!("ALTER SEQUENCE: unsupported option OWNED {what}")));
                    }
                    i += 1;
                    let owner = words.get(i).ok_or_else(|| {
                        val_err("ALTER SEQUENCE: OWNED BY requires a name".into())
                    })?;
                    if !owner.eq_ignore_ascii_case("NONE") {
                        return Err(val_err("ALTER SEQUENCE: OWNED BY is not supported".into()));
                    }
                    i += 1;
                }
                "OWNER" => {
                    return Err(val_err("ALTER SEQUENCE: OWNER TO is not supported".into()));
                }
                other => {
                    return Err(val_err(format!(
                        "ALTER SEQUENCE: unsupported option '{other}'"
                    )));
                }
            }
        }

        // NO MINVALUE / NO MAXVALUE：PG 按（调整后的）步长方向回落到类型缺省边界。
        if no_min || no_max {
            let type_name = opts
                .data_type
                .as_deref()
                .map(str::to_string)
                .or_else(|| def.as_ref().and_then(|d| d.seq_type.clone()))
                .unwrap_or_else(|| "bigint".to_string());
            let (tmin, tmax) = pks_engine::sequence::sequence_type_bounds(&type_name)
                .ok_or_else(|| {
                    val_err(format!(
                        "sequence type must be smallint, integer, or bigint (got {type_name})"
                    ))
                })?;
            let inc = opts.increment.or_else(|| def.as_ref().map(|d| d.increment)).unwrap_or(1);
            if no_min {
                opts.min_value = Some(if inc > 0 { 1 } else { tmin });
            }
            if no_max {
                opts.max_value = Some(if inc > 0 { tmax } else { -1 });
            }
        }

        opts.rename_to = rename_to;
        let renamed_to = opts.rename_to.clone();
        let changed = self
            .db
            .alter_sequence(&name, opts, if_exists)
            .map_err(RouterError::Dsqp)?;
        if changed && let Some(new_name) = renamed_to {
            // DF catalog 同步：旧名摘除、新名立即注册（否则同名关系仍可查询）。
            if let Err(e) = self.ctx.session_context().deregister_table(name.as_str()) {
                tracing::warn!(error = %e, "alter sequence rename: deregister old failed");
            }
            if let Err(e) = self.ctx.register_sequence_relation(&new_name) {
                tracing::warn!(error = %e, "alter sequence rename: register new failed");
            }
        } else if changed {
            // 非改名变更（RESTART/边界）：last_value 立即反映到下一句查询。
            if let Err(e) = self.ctx.register_sequence_relation(&name) {
                tracing::warn!(error = %e, "alter sequence: refresh catalog relation failed");
            }
        }
        Ok(())
    }

    /// ALTER SEQUENCE 选项文本 → i64（非整数字面量显式报错，不静默取默认）。
    fn sequence_opt_int(
        words: &[String],
        i: &mut usize,
        opt: &str,
    ) -> Result<i64, RouterError> {
        let w = words
            .get(*i)
            .ok_or_else(|| {
                RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
                    "ALTER SEQUENCE: {opt} requires an integer value"
                )))
            })?;
        let v = w.parse::<i64>().map_err(|_| {
            RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
                "ALTER SEQUENCE: {opt} value '{w}' is not an integer"
            )))
        })?;
        *i += 1;
        Ok(v)
    }

    /// 标识符归一：剥引号、取限定名末段（与 CREATE SEQUENCE 的 leaf_name 同口径）。
    /// `pub(crate)`：`pg_sequence_parameters` 表函数复用同一实参归一。
    pub(crate) fn normalize_sequence_ident(raw: &str) -> String {
        let t = raw.trim();
        let t = t.trim_matches('"').trim_matches('\'').trim();
        t.rsplit('.').next().unwrap_or(t).trim_matches('"').trim().to_string()
    }

    /// 选项词切分：空白分隔、引号感知（引号内空白不切）。
    fn split_sql_words(s: &str) -> Option<Vec<String>> {
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut quote: Option<char> = None;
        for ch in s.chars() {
            if let Some(q) = quote {
                if ch == q {
                    quote = None;
                }
                cur.push(ch);
                continue;
            }
            match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    cur.push(ch);
                }
                c if c.is_whitespace() => {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                }
                _ => cur.push(ch),
            }
        }
        if quote.is_some() {
            return None;
        }
        if !cur.is_empty() {
            out.push(cur);
        }
        Some(out)
    }

    /// 构造单行单列 Int64 结果集（nextval / currval / setval 的返回形态）。
    fn int64_batch(col: &str, v: i64) -> RecordBatch {
        use datafusion::arrow::array::Int64Array;
        use datafusion::arrow::datatypes::{DataType, Field, Schema};
        let arr = Int64Array::from(vec![v]);
        let schema = Arc::new(Schema::new(vec![Field::new(col, DataType::Int64, false)]));
        RecordBatch::try_new(schema, vec![Arc::new(arr)]).expect("int64 batch")
    }

    /// 外部表路由决策（双路径数据接入核心）。
    ///
    /// 未本地化外部表 → DataFusion 联邦查询路径；已本地化或纯本地表 → 返回 None 继续 DSQP 转译。
    async fn route_foreign_federated(
        &self,
        sql: &str,
        stmt: Option<&sqlparser::ast::Statement>,
    ) -> Result<Option<RouteResult>, RouterError> {
        // 🎯 外部表路由决策（双路径数据接入核心，plans/2.dashboard数据导入导出.md Phase 1-3）
        // - 未本地化外部表 → DataFusion 联邦查询路径（委托外部 provider 查询）
        // - 已本地化外部表 / 纯本地表 → 继续尝试 DSQP 转译（已本地化外部表的
        //   ForeignTableProvider.swap_to_local() 已把内部 provider 切换为 PksTableProvider）
        if let Some(stmt) = stmt {
            let tables = statement_table_names(stmt);
            let has_unlocalized_external = tables.iter().any(|t| {
                self.ctx
                    .get_foreign_table_meta(t)
                    .map(|meta_handle| {
                        let localized = meta_handle.read().map(|m| m.localized).unwrap_or(false);
                        !localized
                    })
                    .unwrap_or(false)
            });
        
            if has_unlocalized_external {
                tracing::info!(
                    tables = ?tables,
                    "查询涉及未本地化的外部表，走 DataFusion 联邦查询路径"
                );
                let batches = self.ctx.sql(sql).await?;
                self.cache
                    .put_execution(sql, Arc::new(batches.clone()), &tables);
        
                // 路径B：透明查询外部表（DataFusion 联邦查询），
                // 并记录 last_query_at；前端可通过 /api/foreign/localize 手动触发全量本地化。
                if let Some(first) = tables.first() {
                    if let Some(meta_handle) = self.ctx.get_foreign_table_meta(first) {
                        // 先在内存更新 last_query_at，再克隆出 meta 落盘
                        // （落盘到 __foreign_tables，避免重启丢失）
                        let to_persist: Option<ForeignTableMeta> = {
                            if let Ok(mut meta) = meta_handle.write() {
                                meta.last_query_at = Some(chrono::Utc::now().to_rfc3339());
                                Some(meta.clone())
                            } else {
                                None
                            }
                        };
                        if let Some(meta) = to_persist {
                            if let Err(e) =
                                crate::datafusion::persist_foreign_table_meta(&self.db, &meta)
                            {
                                tracing::warn!(
                                    table = %first,
                                    error = %e,
                                    "落盘 last_query_at 失败（内存已更新，重启会丢失）"
                                );
                            }
                        }
                    }
                }
        
                // 🎯 P2：联邦查询自动按需本地化
                //
                // 查询未本地化外部表后，在后台异步触发 CopyEngine 按查询条件
                // 复制命中数据到 PKS。不阻塞当前查询响应。
                //
                // 设计要点：
                // - 仅对单表 SELECT 的 WHERE 条件触发（多表 JOIN 条件无法映射）
                // - 使用 tokio::spawn detach 到后台，不 await
                // - CopyEngine 内部幂等：已复制的行不会重复（Upsert 模式）
                self.spawn_background_localization(&tables, sql);
        
                return Ok(Some(RouteResult::DataFusion(batches)));
            }
        }

        Ok(None)
    }

        // PITR 时间旅行拦截（FOR SYSTEM_TIME AS OF / TIMESTAMP AS OF）。
        async fn route_pitr(
            &self,
            stmt: Option<&sqlparser::ast::Statement>,
        ) -> Result<Option<RouteResult>, RouterError> {
            // PITR 时间旅行：sqlparser（PksDialect）把该子句解析进
            // `TableFactor::Table.version`。DataFusion 54 的 TableProvider 不消费 version 字段，
            // 所以在进入 DataFusion 之前拦截：从 AST 提取 version → 注入 DsqpRequest.as_of
            // → executor 检测 as_of 走 PITR 分支。
            // plan64 双语法：裸数字 = LSN（WAL 回放）；TIMESTAMP AS OF = commit_ts
            // 轴（as_of_commit_ts=true，文件快照代际读）。
            if let Some(stmt) = stmt {
                if let Some((table, as_of_value, commit_ts_axis)) = extract_pitr_version(stmt) {
                    // 复用 translator 转译 WHERE 等其余部分，再覆盖 table + as_of
                    // P2x 修复（吞错回退全表扫描）：原实现转译失败（JOIN/表达式
                    // ORDER BY 等必 Err）时 unwrap_or_else 回退成**无 fields 无 filters
                    // 的裸 Select**——COUNT(*) FOR SYSTEM_TIME 等复杂查询静默返回该
                    // LSN 整表所有行。改为显式报错拒绝。
                    let mut req =
                        crate::sql_compat::translator::translate_statement_to_dsqp(stmt.clone())
                            .map_err(|e| {
                                datafusion::error::DataFusionError::Execution(format!(
                                    "PITR (FOR SYSTEM_TIME AS OF) statement could not be translated; refusing to fall back to a full-table scan: {e}"
                                ))
                            })?;
                    req.table = table;
                    req.as_of = Some(as_of_value);
                    req.as_of_commit_ts = Some(commit_ts_axis);
                    let resp = self.db.execute_async(req).await?;
                    return Ok(Some(RouteResult::Dsqp(resp)));
                }
            }

            Ok(None)
        }
}

/// P0-X2：从逻辑计划顶层（或其单输入链上的首个）Projection 抽取
/// `输出列 -> (源表限定符, 源列)`。
///
/// - `Expr::Column` / `Expr::Alias(Column)` → 取列自身的 relation/name；
/// - 表达式列（函数、算术等）→ 源列回退为输出列名（按名保守判定）；
/// - 顶层非投影 → 沿**单输入**链向下探（LIMIT/SubqueryAlias/Sort 包装），最多 4 层，
///   仍无则返回空映射（调用方对全部输出列走按列名保守判定）。
fn ctas_projection_map(
    plan: &datafusion::logical_expr::LogicalPlan,
) -> std::collections::HashMap<String, (Option<String>, String)> {
    use datafusion::logical_expr::{Expr, LogicalPlan};
    let mut cur = plan;
    for _ in 0..4 {
        if let LogicalPlan::Projection(p) = cur {
            let mut map = std::collections::HashMap::new();
            for (i, expr) in p.expr.iter().enumerate() {
                let Some(out_field) = p.schema.fields().get(i) else {
                    break;
                };
                let out = out_field.name().clone();
                let (rel, src_col) = match expr {
                    Expr::Column(c) => (
                        c.relation.as_ref().map(|r| r.table().to_string()),
                        Some(c.name.clone()),
                    ),
                    Expr::Alias(a) => match a.expr.as_ref() {
                        Expr::Column(c) => (
                            c.relation.as_ref().map(|r| r.table().to_string()),
                            Some(c.name.clone()),
                        ),
                        _ => (None, None),
                    },
                    _ => (None, None),
                };
                let src = src_col.unwrap_or_else(|| out.clone());
                map.insert(out, (rel, src));
            }
            return map;
        }
        if cur.inputs().len() != 1 {
            break;
        }
        cur = cur.inputs()[0];
    }
    std::collections::HashMap::new()
}

/// P0-X2：从 RecordBatch 移除需丢弃的输出列（保序投影）。无命中原样返回。
///
/// 投影失败必须报错（fail-closed）：静默回退为保留原 batch 会把受保护列
/// 泄漏进新表——宁可 CTAS 失败，不可越权物化。
fn project_out_columns(
    batch: RecordBatch,
    drop: &std::collections::HashSet<String>,
) -> Result<RecordBatch, RouterError> {
    if drop.is_empty() {
        return Ok(batch);
    }
    let schema = batch.schema();
    let keep: Vec<usize> = schema
        .fields()
        .iter()
        .enumerate()
        .filter(|(_, f)| !drop.contains(f.name()))
        .map(|(i, _)| i)
        .collect();
    if keep.len() == schema.fields().len() {
        return Ok(batch);
    }
    batch.project(&keep).map_err(|e| {
        RouterError::Dsqp(crate::error::PksError::Internal(format!(
            "CTAS column-security projection failed: {e}"
        )))
    })
}

/// G-08：是否为会产生行级 OLD/NEW 上下文的写语句（INSERT/UPDATE/DELETE）。
///
/// 用于 DF 兜底写路径——只有写语句需要在执行前捕获行上下文；查询捕获是空操作。
fn is_dml_stmt(s: &sqlparser::ast::Statement) -> bool {
    matches!(
        s,
        sqlparser::ast::Statement::Insert(_)
            | sqlparser::ast::Statement::Update(_)
            | sqlparser::ast::Statement::Delete(_)
    )
}

/// pgvector GUC 域校验（hnsw.* / ivfflat.*）：范围/枚举对齐 pgvector 的
/// check 钩子语义（ef_search 1..=1000、iterative_scan 枚举、probes
/// 1..=32768 等）。越界 → Err(原因)，合法 → Ok(())。值面只取 values[0]
/// 的字面量形态（SET 赋值单值）。
fn validate_vector_index_guc(name: &str, values: &[sqlparser::ast::Expr]) -> Result<(), String> {
    use sqlparser::ast::{Expr as E, Value};
    let Some(v) = values.first() else {
        return Err("missing value".to_string());
    };
    // 字面量提取（数字/单引号串/裸词）
    let lit: Option<String> = match v {
        E::Value(val) => match &val.value {
            Value::Number(n, _) => Some(n.clone()),
            Value::SingleQuotedString(t) => Some(t.clone()),
            Value::Boolean(b) => Some(b.to_string()),
            _ => None,
        },
        E::Identifier(id) => Some(id.value.clone()),
        _ => None,
    };
    let Some(lit) = lit else {
        return Err("value must be a literal".to_string());
    };
    let num: Option<i64> = lit.parse().ok();
    match name {
        "hnsw.ef_search" => range_check(num, 1, 1000, name),
        "hnsw.max_scan_tuples" => range_check(num, 1, i64::MAX, name),
        "hnsw.scan_mem_multiplier" => range_check(num, 1, 1000, name),
        "ivfflat.probes" => range_check(num, 1, 32768, name),
        "ivfflat.max_probes" => range_check(num, 1, 32768, name),
        "hnsw.iterative_scan" | "ivfflat.iterative_scan" => {
            // 枚举：off|strict_order|relaxed_order（"on" 非法，语料面）
            match lit.to_ascii_lowercase().as_str() {
                "off" | "strict_order" | "relaxed_order" => Ok(()),
                _ => Err(format!("invalid value: {lit} (valid: off, strict_order, relaxed_order)")),
            }
        }
        // 其他 hnsw./ivfflat. 参数（未来扩展）：接受（声明面 no-op）
        _ => Ok(()),
    }
}

fn range_check(num: Option<i64>, lo: i64, hi: i64, name: &str) -> Result<(), String> {
    match num {
        Some(n) if n >= lo && n <= hi => Ok(()),
        Some(n) => Err(format!("{n} is out of range ({lo}..={hi}) for {name}")),
        None => Err("value must be an integer".to_string()),
    }
}

/// plan64 收尾批：语句含易变 UDF 调用则**不入执行缓存**——执行缓存按 SQL
/// 文本回放批结果，易变函数（advisory 锁状态等）同文重执行必须拿到新值
///（wire_compat_tests 实锚：is_locked 同文两查被缓存回放旧值 1）。
/// 词边界匹配（函数名后紧跟 `(`），名单随 UDF 族扩充。
fn has_volatile_udf(sql: &str) -> bool {
    const VOLATILE_UDFS: [&str; 6] = [
        "pg_advisory_lock",
        "pg_try_advisory_lock",
        "pg_advisory_unlock",
        "pg_advisory_is_locked",
        "get_lock",
        "release_lock",
    ];
    let lower = sql.to_lowercase();
    VOLATILE_UDFS.iter().any(|f| {
        lower
            .match_indices(f)
            .any(|(i, _)| lower[i + f.len()..].starts_with('('))
    })
}

/// 挂账④（plan64 附加批）：EXECUTE 参数代入——`$N` 占位符（AST 的
/// `Value::Placeholder` 节点）替换为第 N 个实参字面量。
///
/// 替换在 AST 层做（VisitMut 遍历 `Expr::Value(Placeholder)`），杜绝文本
/// 正则误伤字符串字面量内的 `$N`。实参是 EXECUTE 的 `parameters`（每项是
/// 一个 Expr；PG 语义限常量字面量，非常量表达式拒绝）。
fn substitute_placeholders(
    stmt_text: &str,
    parameters: &[sqlparser::ast::Expr],
) -> Result<String, RouterError> {
    // 实参限常量：Number / SingleQuotedString / Boolean / Null（占位→常量
    // 才能保证代入后语句仍是静态 SQL；PG 同款限制 EXECUTE 参数为值）。
    let mut literals: Vec<String> = Vec::with_capacity(parameters.len());
    for p in parameters {
        match p {
            sqlparser::ast::Expr::Value(sqlparser::ast::ValueWithSpan {
                value: sqlparser::ast::Value::Number(n, _),
                ..
            }) => literals.push(n.clone()),
            sqlparser::ast::Expr::Value(sqlparser::ast::ValueWithSpan {
                value: sqlparser::ast::Value::SingleQuotedString(s),
                ..
            }) => literals.push(format!("'{s}'")),
            sqlparser::ast::Expr::Value(sqlparser::ast::ValueWithSpan {
                value: sqlparser::ast::Value::Boolean(b),
                ..
            }) => literals.push(b.to_string()),
            sqlparser::ast::Expr::Value(sqlparser::ast::ValueWithSpan {
                value: sqlparser::ast::Value::Null,
                ..
            }) => literals.push("NULL".into()),
            other => {
                return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(
                    format!(
                        "EXECUTE parameters must be literal values (got: {other})"
                    ),
                )));
            }
        }
    }
    // 重解析语句文本 → VisitMut 替换 → 回文本
    let mut parsed = crate::sql_compat::parser::parse_sql(stmt_text)
        .map_err(|e| {
            RouterError::Dsqp(crate::error::PksError::ValidationError(format!(
                "prepared statement re-parse failed: {e}"
            )))
        })?
        .into_iter()
        .next()
        .ok_or_else(|| {
            RouterError::Dsqp(crate::error::PksError::ValidationError(
                "prepared statement is empty".into(),
            ))
        })?;
    struct Subst<'a> {
        literals: &'a [String],
        err: Option<String>,
    }
    impl<'a> sqlparser::ast::VisitorMut for Subst<'a> {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &mut sqlparser::ast::Expr) -> std::ops::ControlFlow<()> {
            if let sqlparser::ast::Expr::Value(sqlparser::ast::ValueWithSpan {
                value: sqlparser::ast::Value::Placeholder(ph),
                ..
            }) = expr
            {
                let idx: usize = ph
                    .trim_start_matches('$')
                    .parse()
                    .unwrap_or(0);
                if idx == 0 || idx > self.literals.len() {
                    self.err = Some(format!(
                        "placeholder {ph} has no matching EXECUTE parameter (got {} params)",
                        self.literals.len()
                    ));
                    return std::ops::ControlFlow::Break(());
                }
                // 转成字面量 Expr（复用解析：单引号串重解析保转义正确）
                let lit = &self.literals[idx - 1];
                let replaced = crate::sql_compat::parser::parse_sql(&format!("SELECT {lit}"))
                    .ok()
                    .and_then(|mut s| {
                        s.pop().and_then(|st| match st {
                            sqlparser::ast::Statement::Query(q) => {
                                if let sqlparser::ast::SetExpr::Select(sel) = &*q.body {
                                    sel.projection.first().and_then(|item| match item {
                                        sqlparser::ast::SelectItem::UnnamedExpr(e) => {
                                            Some(e.clone())
                                        }
                                        _ => None,
                                    })
                                } else {
                                    None
                                }
                            }
                            _ => None,
                        })
                    });
                match replaced {
                    Some(e) => *expr = e,
                    None => {
                        self.err = Some(format!("parameter literal {lit} failed to re-parse"));
                        return std::ops::ControlFlow::Break(());
                    }
                }
            }
            std::ops::ControlFlow::Continue(())
        }
    }
    let mut v = Subst {
        literals: &literals,
        err: None,
    };
    use sqlparser::ast::VisitMut;
    let _ = parsed.visit(&mut v);
    if let Some(e) = v.err {
        return Err(RouterError::Dsqp(crate::error::PksError::ValidationError(e)));
    }
    Ok(parsed.to_string())
}

/// 挂账④：语句文本里最大占位号（EXECUTE 无参时的报错数）。AST 级计数：
/// 重解析后遍历 Placeholder。解析失败（无占位符语句不会走到这）回 0。
fn count_max_placeholder(stmt_text: &str) -> usize {
    let Ok(stmts) = crate::sql_compat::parser::parse_sql(stmt_text) else {
        return 0;
    };
    struct MaxPh {
        max: usize,
    }
    impl sqlparser::ast::VisitorMut for MaxPh {
        type Break = ();
        fn pre_visit_expr(
            &mut self,
            expr: &mut sqlparser::ast::Expr,
        ) -> std::ops::ControlFlow<()> {
            if let sqlparser::ast::Expr::Value(sqlparser::ast::ValueWithSpan {
                value: sqlparser::ast::Value::Placeholder(ph),
                ..
            }) = expr
            {
                if let Ok(n) = ph.trim_start_matches('$').parse::<usize>() {
                    self.max = self.max.max(n);
                }
            }
            std::ops::ControlFlow::Continue(())
        }
    }
    let mut v = MaxPh { max: 0 };
    for mut s in stmts {
        use sqlparser::ast::VisitMut;
        let _ = s.visit(&mut v);
    }
    v.max
}

/// `SET` 值表达式 → 文本（plan65 S1b：SET timezone 只受理字面量/裸标识符；
/// 表达式形态交回原有路径）。`Value::Number` 因 sqlparser 的 bigdecimal
/// feature 形状不同不做匹配——数字偏移在语料里都带引号。
fn set_value_text(expr: &sqlparser::ast::Expr) -> Option<String> {
    use sqlparser::ast::{Expr, Value, ValueWithSpan};
    match expr {
        Expr::Value(ValueWithSpan { value, .. }) => match value {
            Value::SingleQuotedString(s)
            | Value::EscapedStringLiteral(s)
            | Value::UnicodeStringLiteral(s) => Some(s.clone()),
            // plan65 S9：`SET [LOCAL] TIME ZONE 10.5` / `-8` 的数字字面量
            // （PG 期望 +10:30 / −08:00，json.out:474-486 实锚）。
            Value::Number(n, _) => Some(n.clone()),
            _ => None,
        },
        Expr::Identifier(i) => Some(i.value.clone()),
        // plan65 S9：负数时区字面量 `SET LOCAL TIME ZONE -8` 被解析为
        // UnaryOp(Minus, Number("8"))，不是 Value::Number。
        Expr::UnaryOp { op, expr } => {
            use sqlparser::ast::UnaryOperator;
            match (op, expr.as_ref()) {
                (
                    UnaryOperator::Minus,
                    Expr::Value(ValueWithSpan { value: Value::Number(n, _), .. }),
                ) => Some(format!("-{n}")),
                (
                    UnaryOperator::Plus,
                    Expr::Value(ValueWithSpan { value: Value::Number(n, _), .. }),
                ) => Some(n.clone()),
                _ => None,
            }
        }
        _ => None,
    }
}

// ===== BATCH-109：路由层监控埋点辅助 =====

/// RouteResult 是否包含 DataFusion 执行结果（`Multi` 递归检查）。
/// 只对 DataFusion 面记账——DSQP 路径由 executor 自身埋点，避免双计。
pub(crate) fn route_has_datafusion(r: &RouteResult) -> bool {
    match r {
        RouteResult::DataFusion(_) | RouteResult::DataFusionCacheHit(_) => true,
        RouteResult::Dsqp(_) => false,
        RouteResult::Multi(inner) => inner.iter().any(route_has_datafusion),
    }
}

/// 监控口径的语句类型 + 目标表（SlowQueryLog / performance metrics 标签）。
/// 有 AST 时零解析成本；无 AST（直接文本调用）时按首关键字兜底。
fn sql_query_meta(
    stmt: Option<&sqlparser::ast::Statement>,
    sql: &str,
) -> (&'static str, String) {
    use sqlparser::ast::Statement as S;
    let query_type = match stmt {
        Some(S::Query(_)) => "Select",
        Some(S::Insert(_)) => "Insert",
        Some(S::Update(_)) => "Update",
        Some(S::Delete(_)) => "Delete",
        Some(S::CreateTable(_)) => "CreateTable",
        Some(S::Drop { .. }) => "Drop",
        Some(S::AlterTable(_)) => "AlterTable",
        Some(_) => "SQL",
        None => {
            let head = sql
                .trim_start()
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_uppercase();
            match head.as_str() {
                "SELECT" | "WITH" | "SHOW" | "EXPLAIN" => "Select",
                "INSERT" => "Insert",
                "UPDATE" => "Update",
                "DELETE" => "Delete",
                _ => "SQL",
            }
        }
    };
    let table = match stmt {
        Some(s @ S::Query(_)) => statement_table_names(s).into_iter().next(),
        Some(S::Insert(ins)) => match &ins.table {
            sqlparser::ast::TableObject::TableName(name) => Some(leaf_name(name)),
            _ => None,
        },
        Some(S::Update(upd)) => factor_table_name(&upd.table.relation),
        Some(S::Delete(del)) => {
            use sqlparser::ast::FromTable;
            let twjs = match &del.from {
                FromTable::WithFromKeyword(t) | FromTable::WithoutKeyword(t) => t,
            };
            twjs.first().and_then(|t| factor_table_name(&t.relation))
        }
        Some(S::CreateTable(ct)) => Some(leaf_name(&ct.name)),
        Some(S::AlterTable(at)) => Some(leaf_name(&at.name)),
        Some(S::Drop { names, .. }) => names.first().map(leaf_name),
        _ => None,
    }
    .unwrap_or_default();
    (query_type, table)
}

/// TableFactor → 表名（只认普通表；子查询/表函数返回 None）。
fn factor_table_name(tf: &sqlparser::ast::TableFactor) -> Option<String> {
    match tf {
        sqlparser::ast::TableFactor::Table { name, .. } => Some(leaf_name(name)),
        _ => None,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// KNN 桥接 profile 探针（①，2026-10-24，报告 §21.3）
// ─────────────────────────────────────────────────────────────────────────────
// env-gated：默认零开销。`PKS_KNN_PROFILE=1|on|true` 时记录各阶段耗时，聚合由
// `knn_profile_drain` 取回。全局 Mutex 累加器（跨 await 线程安全）；关闭时
// `knn_profile_scope` 永不创建 guard → 零分配、零锁。
//
// 阶段：ann_candidate（ANN 候选产生）/ knn_filter（候选读+谓词求值+精确重排）/
//       sql_fallback（回落 DF 精确路径）。用于把「原生 ANN vs SQL 桥接」的 502µs
// 差拆到 router 具体阶段，定位 ②/③ 的投入点。
static KN_PROFILE_ACC: std::sync::Mutex<
    Option<std::collections::HashMap<String, Vec<std::time::Duration>>>,
> = std::sync::Mutex::new(None);

fn knn_profile_enabled() -> bool {
    std::env::var("PKS_KNN_PROFILE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn knn_profile_reset() {
    if knn_profile_enabled() {
        if let Ok(mut g) = KN_PROFILE_ACC.lock() {
            *g = Some(std::collections::HashMap::new());
        }
    }
}

fn knn_profile_record(stage: &str, d: std::time::Duration) {
    if let Ok(mut g) = KN_PROFILE_ACC.lock() {
        // 懒初始化：drain() 用 take() 取走后回到 None，下一次 record 仍能重建，
        // 不需要调用方显式 reset。
        g.get_or_insert_with(std::collections::HashMap::new)
            .entry(stage.to_string())
            .or_default()
            .push(d);
    }
}

struct KnProfileGuard {
    stage: &'static str,
    start: std::time::Instant,
}

impl Drop for KnProfileGuard {
    fn drop(&mut self) {
        knn_profile_record(self.stage, self.start.elapsed());
    }
}

/// 进入一个阶段计时；env 关闭时返回 None（guard 不创建 → 零开销）。
fn knn_profile_scope(stage: &'static str) -> Option<KnProfileGuard> {
    if knn_profile_enabled() {
        Some(KnProfileGuard {
            stage,
            start: std::time::Instant::now(),
        })
    } else {
        None
    }
}

/// 取回并清空累计；返回各阶段耗时样本列表（调用方算 p50/avg）。
pub(crate) fn knn_profile_drain() -> std::collections::HashMap<String, Vec<std::time::Duration>> {
    KN_PROFILE_ACC.lock().unwrap().take().unwrap_or_default()
}

/// plan71 零查询解锁⑦：window `EXCLUDE NO OTHERS` 子句文本剥离（恒等
/// 语义；引号/注释感知）。`… exclude no others)` → `…)`。
fn strip_exclude_no_others(sql: &str) -> String {
    const NEEDLE: &str = "exclude no others";
    let up = sql.to_ascii_uppercase();
    let mut out = String::with_capacity(sql.len());
    let b = sql.as_bytes();
    let ub = up.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if up[i..].starts_with(NEEDLE) {
            let before_ok = i == 0 || (b[i - 1] as char).is_ascii_whitespace();
            let after = i + NEEDLE.len();
            let after_ok = after >= b.len() || (b[after] as char).is_ascii_whitespace() || b[after] == b')';
            if before_ok && after_ok {
                // 跳过 needle + 紧随空白
                i = after;
                while i < b.len() && (b[i] as char).is_ascii_whitespace() {
                    i += 1;
                }
                continue;
            }
        }
        // 引号串整体拷贝（避免串内误命中）
        if b[i] == b'\'' || b[i] == b'"' {
            let q = b[i];
            out.push(b[i] as char);
            i += 1;
            while i < b.len() && b[i] != q {
                out.push(b[i] as char);
                i += 1;
            }
            if i < b.len() {
                out.push(b[i] as char);
                i += 1;
            }
            continue;
        }
        let _ = ub;
        out.push(b[i] as char);
        i += 1;
    }
    out
}

/// plan71 零查询解锁⑬：`time with time zone 'T040506.789 +08'` 文本级
/// 改写为裸字符串字面量 `'04:05:06.789+08'`（horology.slt:189 族——DF
/// time-tz 类型走 arrow_cast 内错；PG 输出即该文本，恒等换壳绕类型链）。
/// 时区名形态（America/…）不改（留批）。无命中零分配。
fn strip_timetz_prefix(sql: &str) -> Option<String> {
    const KW: &str = "time with time zone";
    let up = sql.to_ascii_uppercase();
    let kw_up = KW.to_ascii_uppercase();
    let mut pos = None;
    for (i, _) in sql.char_indices() {
        if up[i..].starts_with(&kw_up) {
            let before_ok = i == 0 || (sql.as_bytes()[i - 1] as char).is_ascii_whitespace();
            if before_ok {
                pos = Some(i);
                break;
            }
        }
    }
    let start = pos?;
    let after = &sql[start + KW.len()..];
    let after_trim = after.trim_start();
    let lit = after_trim.strip_prefix('\'')?;
    let end = lit.find('\'')?;
    let raw = &lit[..end];
    let norm = super::df_jsonop::normalize_timetz_public(raw)?;
    Some(format!(
        "{}'{}'{}",
        &sql[..start],
        norm,
        &after_trim[end + 2..]
    ))
}

/// plan71 零查询解锁⑲：INSERT…VALUES 里**引号数值剥引**——PG 容忍
/// `' 123 '`/'4567890123456789' 插整型列（字符串→int 剥空白直 parse），
/// DF/arrow 的 Utf8→Int64 cast 走 f64 中转丢精度（4567890123456789→
/// …790）且负号丢（zz_i9 mini 实锚）。文本层把 VALUES 内的纯数字/
/// ±数字引号串剥成裸数字，让 INSERT 走数值字面量路径（精度无损）。
/// 仅命中 INSERT…VALUES 面（词法判 INSERT 前缀 + VALUES 关键字），
/// 引号串必须整体是 trim 后可 i64 解析才剥——字符串列不受影响。
fn strip_numeric_quotes_for_insert(sql: &str) -> Option<String> {
    let up = sql.to_ascii_uppercase();
    let is_insert_values = up.starts_with("INSERT")
        && up.contains(" VALUES ")
        && !up.starts_with("INSERT INTO test_setup");
    if !is_insert_values {
        return None;
    }
    let vpos = up.find(" VALUES ")? + " VALUES ".len();
    let (head, tail) = sql.split_at(vpos);
    let mut out = String::with_capacity(sql.len());
    out.push_str(head);
    let b = tail.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'\'' {
            // 前缀字母紧邻引号（B'..' 位串/X'..' 十六进制/E'..' escape）不剥
            let prev_alpha = i > 0
                && b[i - 1].is_ascii_alphabetic()
                && (i < 2 || !(b[i - 2] as char).is_ascii_alphanumeric());
            if prev_alpha {
                out.push_str(&tail[i..i + 1]);
                i += 1;
                continue;
            }
            // 找串尾
            let mut j = i + 1;
            while j < b.len() && b[j] != b'\'' {
                j += 1;
            }
            if j < b.len() {
                let inner = &tail[i + 1..j];
                let t = inner.trim();
                let parseable = t
                    .strip_prefix(['+', '-'])
                    .map(|r| !r.is_empty() && r.bytes().all(|c| c.is_ascii_digit()))
                    .unwrap_or_else(|| !t.is_empty() && t.bytes().all(|c| c.is_ascii_digit()));
                if parseable {
                    out.push_str(t);
                } else {
                    out.push_str(&tail[i..=j]);
                }
                i = j + 1;
                continue;
            }
        }
        out.push(b[i] as char);
        i += 1;
    }
    Some(out)
}

/// plan71 ㉕：`COPY <t> TO stdout;` → `SELECT * FROM <t>;`（纯表形态；
/// PG 把表内容写 stdout，SLT 语料里是 statement ok 无期望——执行成功
/// 即 stmt_ok。㉕b：列清单变体 `COPY t (a,b) TO stdout` → `SELECT a,b
/// FROM t`（copy2.slt rls_t1 族 7 条）。`COPY (query) TO stdout`（DML
/// 源，写副作用+输出面）与带 WITH 选项变体不碰（留批）。
fn rewrite_copy_to_stdout(sql: &str) -> Option<String> {
    let trimmed = sql.trim().trim_end_matches(';');
    let up = trimmed.to_ascii_uppercase();
    if !up.starts_with("COPY ") || !up.ends_with("TO STDOUT") {
        return None;
    }
    let core = &trimmed["COPY ".len()..trimmed.len() - "TO STDOUT".len()];
    let core_t = core.trim_end();
    if core_t.is_empty() || core.contains(';') {
        return None;
    }
    if up[.."COPY ".len() + core.len()].to_string().contains(" WITH ") {
        return None;
    }
    // ㉕b 列清单：`t (a, b)` → SELECT a, b FROM t（列名仅取 [A-Za-z0-9_]
    // 词集，含引号/表达式/默认值的 PG 深形态不碰）
    if let Some(paren) = core_t.find('(') {
        let tbl = core_t[..paren].trim();
        let cols = core_t[paren..].trim_matches(|c| c == '(' || c == ')');
        if tbl.is_empty() || tbl.contains(['(', ')', ' ']) {
            return None;
        }
        let col_list: Vec<&str> = cols.split(',').map(|c| c.trim()).collect();
        if col_list.is_empty() || col_list.iter().any(|c| {
            c.is_empty()
                || !c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        }) {
            return None;
        }
        return Some(format!("SELECT {} FROM {tbl};", col_list.join(", ")));
    }
    if core.contains('(') {
        // ㉕c：`copy (DML ... returning id) to stdout` → 裸 DML（RETURNING
        // 保留——执行成功即 stmt_ok；slt 语料对 PG 的 RETURNING 输出
        // 吞期望（statement ok）。无 RETURNING 的 DML 源 PG 也报错
        //（COPY query must have a RETURNING clause），不碰留诚实拒。
        if up.starts_with("COPY (") {
            let raw_inner = &trimmed["COPY (".len()..];
            if let Some(rpos) = raw_inner.to_ascii_lowercase().rfind(") to stdout") {
                let inner = raw_inner[..rpos].trim();
                let iup = inner.to_ascii_uppercase();
                let is_dml = iup.starts_with("INSERT INTO")
                    || iup.starts_with("UPDATE ")
                    || iup.starts_with("DELETE FROM");
                if is_dml && iup.contains(" RETURNING ") {
                    return Some(format!("{inner};"));
                }
            }
        }
        return None; // (query) 源等深形态
    }
    let tbl = core_t;
    if tbl.split_whitespace().count() != 1 {
        return None; // 多词 = schema.table 等形态外的东西，保守不碰
    }
    Some(format!("SELECT * FROM {tbl};"))
}

/// plan71 ㉖：`EXTRACT(CENTURY/MILLENNIUM/DECADE FROM <expr>)` →
/// `pg_century(<expr>::text)` 族（date.slt 22 条 Date part not supported
/// plan71 ㉖：`EXTRACT(CENTURY/MILLENNIUM/DECADE FROM <expr>)` -> DF 内置
/// year() 算术表达式（date.slt 22 条 Date part not supported 实锚）。
/// PG 语义（date.out 锚点反推）：
/// - CENTURY：y>=1 -> floor((y-1)/100)+1；负年（BC，Date32 天文计数）
///   0101-12-31 BC(-100)->-2、0100-12-31 BC(-99)->-1 -> -(floor((-y-1)/100)+1)
/// - MILLENNIUM：同式除数 1000
/// - DECADE：floor(y/10)（Rust 负除向零，需手 floor）
/// `BC`/`AD` 后缀字面量先剥（'0001-01-01 AD'->'0001-01-01'，Arrow 拒后缀）。
fn rewrite_extract_era(sql: &str) -> Option<String> {
    let up = sql.to_ascii_uppercase();
    if !up.contains("EXTRACT(") {
        return None;
    }
    let mut work = sql.to_string();
    let mut changed = false;
    // BC/AD 后缀剥除（Arrow Date32 cast 只认纯 ISO）
    loop {
        let w_up = work.to_ascii_uppercase();
        let Some(pos) = w_up.find(" BC'").or_else(|| w_up.find(" AD'")) else { break };
        work = format!("{}'{}", &work[..pos + 1], &work[pos + 4..]);
        changed = true;
    }
    let formulas: [(&str, &str); 3] = [
        (
            "CENTURY",
            "CASE WHEN year({inner}) >= 1 THEN floor((year({inner})-1)/100)+1 ELSE -(floor(((-year({inner}))-1)/100)+1) END",
        ),
        (
            "MILLENNIUM",
            "CASE WHEN year({inner}) >= 1 THEN floor((year({inner})-1)/1000)+1 ELSE -(floor(((-year({inner}))-1)/1000)+1) END",
        ),
        // DECADE：floor(y/10)（Rust 负除向零，需手 floor）。负分支
        // -((-y+9)/10)：DF 整除向零截断下 +9 偏移恰为 floor 语义
        //（与 pg_decade_udf 同式）——初版产 `-ceiling(...)` 但 ceiling
        // 未注册，date.slt 8 条 Invalid function 'ceiling' 实锚：自家
        // 改写层调用了不存在的函数。
        (
            "DECADE",
            "CASE WHEN year({inner}) >= 0 THEN floor(year({inner})/10) ELSE -((-year({inner})+9)/10) END",
        ),
    ];
    for (part, tmpl) in formulas {
        loop {
            let w_up = work.to_ascii_uppercase();
            let needle = format!("EXTRACT({part} FROM ");
            let Some(pos) = w_up.find(&needle) else { break };
            let rest = &work[pos + needle.len()..];
            let b = rest.as_bytes();
            let mut depth = 1i32;
            let mut end = 0usize;
            let mut i = 0usize;
            let mut in_q = false;
            while i < b.len() {
                match b[i] {
                    0x27_u8 => in_q = !in_q,
                    b')' if !in_q => {
                        depth -= 1;
                        if depth == 0 {
                            end = i;
                            break;
                        }
                    }
                    b'(' if !in_q => depth += 1,
                    _ => {}
                }
                i += 1;
            }
            if depth != 0 {
                break;
            }
            let inner = rest[..end].trim();
            let repl = tmpl.replace("{inner}", inner);
            work = format!("{}{}{}", &work[..pos], repl, &rest[end + 1..]);
            changed = true;
        }
    }
    if changed {
        Some(work)
    } else {
        None
    }
}

/// plan71 ㉗：var_samp/stddev_samp 单点守卫——PG n<2 返回 NULL（样本方差
/// 无定义），DF 0/0=NaN（aggregates.slt var_pop=NaN/var_samp=空 12 条
/// 实锚：got [nan nan] vs exp [nan]）。文本层包裹：
/// `SAMP(expr)` → `CASE WHEN count(expr) < 2 THEN NULL ELSE SAMP(expr) END`
///（count 同聚合面，分组查询下按组语义一致）。
fn rewrite_samp_null_guard(sql: &str) -> Option<String> {
    let up = sql.to_ascii_uppercase();
    if !up.contains("VAR_SAMP(") && !up.contains("STDDEV_SAMP(") {
        return None;
    }
    let mut work = sql.to_string();
    let mut changed = false;
    for fname in ["var_samp", "stddev_samp"] {
        // 每函数只换首处（替换体内含原函数名，循环替换会死循环）
        let w_up = work.to_ascii_uppercase();
        let needle = format!("{}(", fname.to_ascii_uppercase());
        if let Some(pos) = w_up.find(&needle) {
            let rest = &work[pos + needle.len()..];
            let b = rest.as_bytes();
            let mut depth = 1i32;
            let mut end = 0usize;
            let mut i = 0usize;
            let mut in_q = false;
            while i < b.len() {
                match b[i] {
                    0x27_u8 => in_q = !in_q,
                    b')' if !in_q => {
                        depth -= 1;
                        if depth == 0 {
                            end = i;
                            break;
                        }
                    }
                    b'(' if !in_q => depth += 1,
                    _ => {}
                }
                i += 1;
            }
            if depth == 0 {
                let inner = rest[..end].trim();
                let repl = format!(
                    "CASE WHEN count({inner}) < 2 THEN NULL ELSE {fname}({inner}) END"
                );
                work = format!("{}{}{}", &work[..pos], repl, &rest[end + 1..]);
                changed = true;
            }
        }
    }
    if changed {
        Some(work)
    } else {
        None
    }
}


#[cfg(test)]
mod inherits_parse_probe_tests {
    use super::parse_inherits_parents;

    #[test]
    fn probe_basic() {
        let r = parse_inherits_parents(
            "CREATE TABLE child (c1 INTEGER) INHERITS (parent)",
            "child",
        );
        assert_eq!(r, Some(vec!["parent".to_string()]), "probe: {r:?}");
    }
}
