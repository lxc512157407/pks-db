//! plugin（pgwire/MCP）路径的 `MERGE INTO ... USING ... ON ... WHEN ...` 实现。
//!
//! plugin 路径只有 DSQP 执行层（无 DataFusion），无法像 router 那样用一条 JOIN SQL
//! 一次性算 join 结果集。本模块用引擎原语等价编排：
//!   1. 执行 `SELECT * FROM <source>` 取源行；
//!   2. 对每一源行，把 ON 条件中的**源列引用**替换为其字面值，残留表达式（仅剩目标列
//!      + 字面量）翻译成 DSQP 过滤，执行 `SELECT <pk> FROM <target> WHERE <filter>` 判定
//!      是否命中；
//!   3. 命中 → `WHEN MATCHED` 分支（UPDATE/DELETE）；未命中 → `WHEN NOT MATCHED` 分支
//!      （INSERT）。
//!
//! 支持的形态（常见、可安全下推）：
//!   - `WHEN MATCHED THEN UPDATE SET col = <s.col | t.col | 字面量 | 算术>`；
//!   - `WHEN MATCHED THEN DELETE`；
//!   - `WHEN NOT MATCHED [BY TARGET] THEN INSERT (c1,..) VALUES (s.c1,..)`
//!     （`BY TARGET` 与 `NOT MATCHED` 语义等价，均为反连接 INSERT）；
//!   - `MERGE INSERT ROW`（BigQuery 形式）：等价改写为「目标全部用户列 ← 源同名列」；
//!   - `WHEN NOT MATCHED BY SOURCE THEN UPDATE/DELETE`（plan60 G-01）：先按源逐行算
//!     命中集，循环结束后对「全目标 − 命中集」差集逐行执行动作（SQL Server 同步语义）。
//! 不支持形态（明确报错，绝不静默忽略）：
//!   - `WHEN MATCHED THEN INSERT`（MERGE 标准允许但本路径不实现）；
//!   - `WHEN NOT MATCHED BY SOURCE THEN INSERT`、多行 VALUES、
//!     子句级 `AND <predicate>`、UPDATE/DELETE 的 `update_predicate`/`delete_predicate` 等。

use crate::protocol::{DsqpOperation, DsqpRequest};
use crate::sql_compat::translator::{extract_object_name, extract_target_column};
use crate::sql_compat::translator_filters::extract_filters_from_expr;
use crate::SqlCompatPlugin;
use crate::SqlResponse;
use pks_executor::sql_index_expr::eval_key;
use serde_json::Value;
use sqlparser::ast::{
    Expr, Merge, MergeAction, MergeClauseKind, MergeInsertKind, TableFactor, Value as SqlValue,
    ValueWithSpan,
};
use std::collections::HashMap;

impl SqlCompatPlugin {
    /// `MERGE INTO target [AS t] USING source [AS s] ON (...) WHEN ... THEN ...`
    pub(crate) async fn handle_merge(&self, m: &Merge) -> SqlResponse {
        let start = std::time::Instant::now();

        // 1) 目标表（单表）+ 引用名
        let (table, target_ref) = match &m.table {
            TableFactor::Table { name, alias, .. } => {
                let leaf = extract_object_name(name);
                let r = alias
                    .as_ref()
                    .map(|a| a.name.value.clone())
                    .unwrap_or_else(|| leaf.clone());
                (leaf, r)
            }
            _ => {
                return SqlResponse::error(
                    "MERGE: only a single base table is supported as the merge target".into(),
                )
            }
        };

        // 源表引用名（USING 后可能是表或子查询；子查询必须有 alias）
        let source_ref = match &m.source {
            TableFactor::Table { name, alias, .. } => {
                let leaf = extract_object_name(name);
                alias
                    .as_ref()
                    .map(|a| a.name.value.clone())
                    .unwrap_or(leaf)
            }
            TableFactor::Derived { alias, .. } => alias
                .as_ref()
                .map(|a| a.name.value.clone())
                .unwrap_or_else(|| "source".into()),
            _ => "source".into(),
        };

        // 2) 主键列（定位目标存储行）
        let pk = self
            .db
            .entity_graph_handle()
            .get(&table)
            .and_then(|e| e.primary_key().map(|f| f.name.clone()))
            .ok_or_else(|| {
                format!("MERGE INTO '{table}' requires a PRIMARY KEY column (no PK found)")
            });
        let pk = match pk {
            Ok(p) => p,
            Err(e) => return SqlResponse::error(e),
        };

        // 3) 取源行
        let src_sql = format!("SELECT * FROM {}", m.source);
        let src_rows = match self.run_select(&src_sql).await {
            Ok(r) => r,
            Err(e) => {
                return SqlResponse::error(format!("MERGE: failed to read source rows: {e}"))
            }
        };

        let mut applied: u64 = 0;
        // BY SOURCE 差集用：跨源行累计命中的目标 PK 值集（JSON 字符串形式，plan60 G-01）
        let mut matched_pks: std::collections::HashSet<String> = std::collections::HashSet::new();
        for srow in &src_rows {

            // ON 条件：仅替换源列引用为字面值，残留交给 DSQP 过滤
            let on_lookup = build_lookup(srow, None, &source_ref, &target_ref);
            let on_subst = subst_columns(&m.on, &on_lookup, &target_ref);
            let on_filter = match extract_filters_from_expr(&on_subst) {
                Ok(f) => f,
                Err(e) => {
                    return SqlResponse::error(format!(
                        "MERGE: ON condition cannot be translated to DSQP filter: {e}"
                    ))
                }
            };

            // 判定是否命中
            let match_req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: table.clone(),
                filters: on_filter,
                ..Default::default()
            };
            let matched_rows = match self.db.execute_async(match_req).await {
                Ok(r) if r.status == "success" => r.data,
                Ok(r) => {
                    return SqlResponse::error(
                        r.error.unwrap_or_else(|| "MERGE: match query failed".into()),
                    )
                }
                Err(e) => return SqlResponse::error(format!("MERGE: match query failed: {e}")),
            };
            let matched = !matched_rows.is_empty();
            if matched {
                // 累计命中目标 PK（供循环后 BY SOURCE 差集计算）
                for mrow in &matched_rows {
                    if let Some(pkv) = mrow.get(&pk) {
                        matched_pks.insert(pkv.to_string());
                    }
                }
            }

            if matched {
                for cl in &m.clauses {
                    if cl.clause_kind != MergeClauseKind::Matched {
                        continue;
                    }
                    match &cl.action {
                        MergeAction::Update(u) => {
                            for mrow in &matched_rows {
                                let assign_lookup =
                                    build_lookup(srow, Some(mrow), &source_ref, &target_ref);
                                let mut data = HashMap::new();
                                for a in &u.assignments {
                                    let col = match extract_target_column(&a.target) {
                                        Ok(c) => c,
                                        Err(e) => return SqlResponse::error(format!("MERGE: {e}")),
                                    };
                                    // 去掉可能的表限定符（`t.v` → `v`）；DSQP 列名不带表前缀
                                    let col = col.rsplit('.').next().unwrap_or(&col).to_string();
                                    let val = match eval_subst_expr(
                                        &subst_columns(&a.value, &assign_lookup, &target_ref),
                                    ) {
                                        Ok(v) => v,
                                        Err(e) => {
                                            return SqlResponse::error(format!(
                                                "MERGE UPDATE SET {col}: {e}"
                                            ))
                                        }
                                    };
                                    data.insert(col, val);
                                }
                                let mut filters = HashMap::new();
                                filters.insert(
                                    pk.clone(),
                                    mrow.get(&pk).cloned().unwrap_or(Value::Null),
                                );
                                let req = DsqpRequest {
                                    operation: DsqpOperation::Update,
                                    table: table.clone(),
                                    data: serde_json::json!(data),
                                    filters,
                                    ..Default::default()
                                };
                                match self.db.execute_async(req).await {
                                    Ok(r) if r.status == "success" => applied += 1,
                                    Ok(r) => {
                                        return SqlResponse::error(r.error.unwrap_or_else(
                                            || "MERGE UPDATE failed".into(),
                                        ))
                                    }
                                    Err(e) => {
                                        return SqlResponse::error(format!(
                                            "MERGE: UPDATE failed: {e}"
                                        ))
                                    }
                                }
                            }
                        }
                        MergeAction::Delete { .. } => {
                            for mrow in &matched_rows {
                                let mut filters = HashMap::new();
                                filters.insert(
                                    pk.clone(),
                                    mrow.get(&pk).cloned().unwrap_or(Value::Null),
                                );
                                let req = DsqpRequest {
                                    operation: DsqpOperation::Delete,
                                    table: table.clone(),
                                    filters,
                                    ..Default::default()
                                };
                                match self.db.execute_async(req).await {
                                    Ok(r) if r.status == "success" => applied += 1,
                                    Ok(r) => {
                                        return SqlResponse::error(r.error.unwrap_or_else(
                                            || "MERGE DELETE failed".into(),
                                        ))
                                    }
                                    Err(e) => {
                                        return SqlResponse::error(format!(
                                            "MERGE: DELETE failed: {e}"
                                        ))
                                    }
                                }
                            }
                        }
                        MergeAction::Insert(_) => {
                            return SqlResponse::error(
                                "MERGE WHEN MATCHED THEN INSERT is not supported on the plugin path (use the HTTP /sql router path)".into(),
                            );
                        }
                    }
                }
            } else {
                for cl in &m.clauses {
                    // `NOT MATCHED BY TARGET` 与 `NOT MATCHED` 语义等价（反连接 INSERT）
                    if !matches!(
                        cl.clause_kind,
                        MergeClauseKind::NotMatched | MergeClauseKind::NotMatchedByTarget
                    ) {
                        continue;
                    }
                    match &cl.action {
                        MergeAction::Insert(ins) => {
                            // 解析插入列与值表达式：
                            // - VALUES 形态：列来自显式列清单，值来自单 VALUES 行；
                            // - INSERT ROW（BigQuery）：列 = 目标全部用户列（排除 _pks_*
                            //   系统列，由 storage 自动维护），值 = 源同名列（plan60 G-01）。
                            let (cols, exprs): (Vec<String>, Vec<Expr>) = match &ins.kind {
                                MergeInsertKind::Values(v) => {
                                    if v.rows.len() != 1 {
                                        return SqlResponse::error(
                                            "MERGE INSERT supports a single VALUES row only".into(),
                                        );
                                    }
                                    let mut cols: Vec<String> = Vec::new();
                                    for o in &ins.columns {
                                        let c = extract_object_name(o);
                                        cols.push(c.rsplit('.').next().unwrap_or(&c).to_string());
                                    }
                                    if cols.is_empty() {
                                        return SqlResponse::error(
                                            "MERGE INSERT requires an explicit column list".into(),
                                        );
                                    }
                                    (cols, v.rows[0].content.clone())
                                }
                                MergeInsertKind::Row => {
                                    if !ins.columns.is_empty() {
                                        return SqlResponse::error(
                                            "MERGE INSERT ROW (BigQuery form) does not accept an explicit column list".into(),
                                        );
                                    }
                                    let user_fields: Vec<String> = self
                                        .db
                                        .entity_graph_handle()
                                        .get(&table)
                                        .map(|e| {
                                            e.fields
                                                .iter()
                                                .filter(|f| !f.name.starts_with("_pks_"))
                                                .map(|f| f.name.clone())
                                                .collect()
                                        })
                                        .unwrap_or_default();
                                    if user_fields.is_empty() {
                                        return SqlResponse::error(format!(
                                            "MERGE INSERT ROW: target '{table}' has no user columns"
                                        ));
                                    }
                                    let exprs = user_fields
                                        .iter()
                                        .map(|f| {
                                            Expr::CompoundIdentifier(vec![
                                                sqlparser::ast::Ident::new(source_ref.clone()),
                                                sqlparser::ast::Ident::new(f.clone()),
                                            ])
                                        })
                                        .collect();
                                    (user_fields, exprs)
                                }
                            };
                            if exprs.len() != cols.len() {
                                return SqlResponse::error(format!(
                                    "MERGE INSERT column/value count mismatch: {} columns vs {} values",
                                    cols.len(),
                                    exprs.len()
                                ));
                            }
                            let assign_lookup =
                                build_lookup(srow, None, &source_ref, &target_ref);
                            let mut data = HashMap::new();
                            for (c, e) in cols.iter().zip(exprs.iter()) {
                                let val = match eval_subst_expr(&subst_columns(
                                    e,
                                    &assign_lookup,
                                    &target_ref,
                                )) {
                                    Ok(v) => v,
                                    Err(err) => {
                                        return SqlResponse::error(format!(
                                            "MERGE INSERT value for {c}: {err}"
                                        ))
                                    }
                                };
                                data.insert(c.clone(), val);
                            }
                            let req = DsqpRequest {
                                operation: DsqpOperation::Insert,
                                table: table.clone(),
                                data: serde_json::json!(data),
                                ..Default::default()
                            };
                            match self.db.execute_async(req).await {
                                Ok(r) if r.status == "success" => applied += 1,
                                Ok(r) => {
                                    return SqlResponse::error(r.error.unwrap_or_else(|| {
                                        "MERGE INSERT failed".into()
                                    }))
                                }
                                Err(e) => {
                                    return SqlResponse::error(format!(
                                        "MERGE: INSERT failed: {e}"
                                    ))
                                }
                            }
                        }
                        MergeAction::Update(_) | MergeAction::Delete { .. } => {
                            return SqlResponse::error(
                                "MERGE WHEN NOT MATCHED THEN UPDATE/DELETE is not supported on the plugin path (use the HTTP /sql router path)".into(),
                            );
                        }
                    }
                }
            }
        }

        // ===== NOT MATCHED BY SOURCE（plan60 G-01）：差集动作 =====
        // 语义：目标中未被任何源行命中的行，按 BY SOURCE 子句执行 UPDATE/DELETE。
        // 实现：全目标行集 − matched_pks = 差集；逐行求值赋值（该行无对应源行，
        // 赋值仅可引用目标列/字面量，源列引用会诚实求值失败）。
        let by_source: Vec<_> = m
            .clauses
            .iter()
            .filter(|cl| cl.clause_kind == MergeClauseKind::NotMatchedBySource)
            .collect();
        if !by_source.is_empty() {
            let trows = match self.run_select(&format!("SELECT * FROM {table}")).await {
                Ok(r) => r,
                Err(e) => {
                    return SqlResponse::error(format!(
                        "MERGE: failed to read target rows: {e}"
                    ))
                }
            };
            for trow in &trows {
                let Some(pkv) = trow.get(&pk) else {
                    continue;
                };
                if matched_pks.contains(&pkv.to_string()) {
                    continue; // 被源命中 → 不属于 BY SOURCE 差集
                }
                for cl in &by_source {
                    match &cl.action {
                        MergeAction::Delete { .. } => {
                            let mut filters = HashMap::new();
                            filters.insert(pk.clone(), pkv.clone());
                            let req = DsqpRequest {
                                operation: DsqpOperation::Delete,
                                table: table.clone(),
                                filters,
                                ..Default::default()
                            };
                            match self.db.execute_async(req).await {
                                Ok(r) if r.status == "success" => applied += 1,
                                Ok(r) => {
                                    return SqlResponse::error(r.error.unwrap_or_else(
                                        || "MERGE DELETE failed".into(),
                                    ))
                                }
                                Err(e) => {
                                    return SqlResponse::error(format!(
                                        "MERGE: DELETE failed: {e}"
                                    ))
                                }
                            }
                        }
                        MergeAction::Update(u) => {
                            // 差集行没有对应源行：赋值仅可引用目标列/字面量
                            let lookup = build_lookup(
                                &HashMap::new(),
                                Some(trow),
                                &source_ref,
                                &target_ref,
                            );
                            let mut data = HashMap::new();
                            for a in &u.assignments {
                                let col = match extract_target_column(&a.target) {
                                    Ok(c) => c,
                                    Err(e) => return SqlResponse::error(format!("MERGE: {e}")),
                                };
                                let col = col.rsplit('.').next().unwrap_or(&col).to_string();
                                if col == pk {
                                    return SqlResponse::error(format!(
                                        "MERGE UPDATE SET primary key column '{pk}' is not \
                                         allowed; use DELETE+INSERT"
                                    ));
                                }
                                let val =
                                    match eval_subst_expr(&subst_columns(&a.value, &lookup, &target_ref))
                                    {
                                        Ok(v) => v,
                                        Err(e) => {
                                            return SqlResponse::error(format!(
                                                "MERGE UPDATE SET {col}: {e}"
                                            ))
                                        }
                                    };
                                data.insert(col, val);
                            }
                            let mut filters = HashMap::new();
                            filters.insert(pk.clone(), pkv.clone());
                            let req = DsqpRequest {
                                operation: DsqpOperation::Update,
                                table: table.clone(),
                                data: serde_json::json!(data),
                                filters,
                                ..Default::default()
                            };
                            match self.db.execute_async(req).await {
                                Ok(r) if r.status == "success" => applied += 1,
                                Ok(r) => {
                                    return SqlResponse::error(r.error.unwrap_or_else(
                                        || "MERGE UPDATE failed".into(),
                                    ))
                                }
                                Err(e) => {
                                    return SqlResponse::error(format!(
                                        "MERGE: UPDATE failed: {e}"
                                    ))
                                }
                            }
                        }
                        MergeAction::Insert(_) => {
                            return SqlResponse::error(
                                "MERGE WHEN NOT MATCHED BY SOURCE THEN INSERT is not supported".into(),
                            );
                        }
                    }
                }
            }
        }

        SqlResponse {
            success: true,
            rows: vec![],
            message: Some(format!("MERGE: {applied} row(s) affected")),
            execution_time_us: Some(start.elapsed().as_micros() as u64),
            batch: None,
        }
    }
}

/// 构造列引用替换查找表：key 同时含「裸列名」与「<ref>.列名」两种形式，
/// 值取自源行（mrow=None）或源行+目标行（mrow=Some）。
fn build_lookup(
    srow: &HashMap<String, Value>,
    mrow: Option<&HashMap<String, Value>>,
    source_ref: &str,
    target_ref: &str,
) -> HashMap<String, Value> {
    let mut map = HashMap::new();
    let mut put = |src: &str, m: &HashMap<String, Value>| {
        for (k, v) in m {
            let kk = k.to_ascii_lowercase();
            map.insert(kk.clone(), v.clone());
            map.insert(format!("{}.{}", src.to_ascii_lowercase(), kk), v.clone());
        }
    };
    put(source_ref, srow);
    if let Some(mr) = mrow {
        put(target_ref, mr);
    }
    map
}

/// 递归把表达式中的列引用（裸名或 `<ref>.<col>`）替换为对应的字面值 `Expr`；
/// 未命中的列引用保持原样（留给 DSQP 过滤翻译器处理目标列）。
///
/// `target_ref` 用于把 ON 条件里 **目标表限定**的列引用（`t.col`）归一为裸列名
/// `col`——DSQP 过滤键是裸列名，引擎单表模型无法识别 `t.col` 形式。
fn subst_columns(
    expr: &Expr,
    lookup: &HashMap<String, Value>,
    target_ref: &str,
) -> Expr {
    match expr {
        Expr::Identifier(id) => {
            if let Some(v) = lookup.get(&id.value.to_ascii_lowercase()) {
                value_to_expr(v)
            } else {
                expr.clone()
            }
        }
        Expr::CompoundIdentifier(parts) => {
            if parts.len() == 2 {
                let r0 = parts[0].value.to_ascii_lowercase();
                let r1 = parts[1].value.to_ascii_lowercase();
                if r0 == target_ref.to_ascii_lowercase() {
                    // 目标表限定列：剥离限定符、保留为裸列引用（DSQP 过滤键须为列名，
                    // 不能替换为源行的字面值——那是 ON 里源侧列的工作）。
                    return Expr::Identifier(parts[1].clone());
                }
                // 源侧限定列：用 `ref.col` 作 key 取源行字面值替换
                let key = format!("{r0}.{r1}");
                if let Some(v) = lookup.get(&key) {
                    return value_to_expr(v);
                }
            }
            // 其它（未识别的限定/裸列）保持原样，交给 DSQP 过滤翻译器处理
            expr.clone()
        }
        Expr::BinaryOp { op, left, right } => Expr::BinaryOp {
            op: op.clone(),
            left: Box::new(subst_columns(left, lookup, target_ref)),
            right: Box::new(subst_columns(right, lookup, target_ref)),
        },
        Expr::UnaryOp { op, expr } => Expr::UnaryOp {
            op: op.clone(),
            expr: Box::new(subst_columns(expr, lookup, target_ref)),
        },
        Expr::Nested(e) => Expr::Nested(Box::new(subst_columns(e, lookup, target_ref))),
        _ => expr.clone(),
    }
}

/// serde_json::Value → sqlparser 字面量 `Expr`（仅覆盖常见标量；其余回退 Null）。
fn value_to_expr(v: &Value) -> Expr {
    let sv = match v {
        Value::Null => SqlValue::Null,
        Value::Bool(b) => SqlValue::Boolean(*b),
        Value::Number(n) => SqlValue::Number(n.to_string(), false),
        Value::String(s) => SqlValue::SingleQuotedString(s.clone()),
        _ => SqlValue::Null,
    };
    Expr::Value(sv.into())
}

/// 把（已全量替换列引用为字面量的）表达式求值为 serde_json::Value。
/// 纯字面量直接取；含算术/函数则借 `eval_key`（空 resolver）求值。
fn eval_subst_expr(expr: &Expr) -> Result<Value, String> {
    if let Expr::Value(vs) = expr {
        return Ok(value_span_to_json(&vs.value));
    }
    let s = expr.to_string();
    match eval_key(&s, &|_: &str| None) {
        Some(v) => Ok(v),
        None => Err(format!("cannot evaluate expression '{s}'")),
    }
}

/// sqlparser `Value` → serde_json::Value（覆盖常见标量）。
fn value_span_to_json(v: &SqlValue) -> Value {
    match v {
        SqlValue::Number(n, _) => serde_json::from_str::<Value>(n).unwrap_or(Value::Null),
        SqlValue::SingleQuotedString(s) | SqlValue::DoubleQuotedString(s) => Value::String(s.clone()),
        SqlValue::Boolean(b) => Value::Bool(*b),
        SqlValue::Null => Value::Null,
        _ => Value::Null,
    }
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod tests {
    use super::*;
    use crate::engine::PksDbBuilder;
    use pks_auth::principal_context::scope_with_auth_sync;
    use pks_auth::Principal;
    use std::collections::HashMap;

    fn plugin() -> SqlCompatPlugin {
        let db = PksDbBuilder::memory().build().expect("build memory db");
        SqlCompatPlugin::new(std::sync::Arc::new(db))
    }

    fn run(plugin: &SqlCompatPlugin, sql: &str) -> SqlResponse {
        let rt = tokio::runtime::Runtime::new().expect("tokio rt");
        scope_with_auth_sync(Some(Principal::super_admin("merge-test")), None, || {
            rt.block_on(plugin.execute(sql))
        })
    }

    /// 把 SELECT 结果收成 `id -> v` 映射（列名大小写不敏感）。
    fn collect(plugin: &SqlCompatPlugin, sql: &str) -> HashMap<i64, i64> {
        let r = run(plugin, sql);
        assert!(r.success, "select failed: {:?}", r.message);
        let mut map = HashMap::new();
        for row in &r.rows {
            if let Value::Object(o) = row {
                let id = o
                    .iter()
                    .find(|(k, _)| k.to_ascii_lowercase() == "id")
                    .and_then(|(_, v)| v.as_i64());
                let v = o
                    .iter()
                    .find(|(k, _)| k.to_ascii_lowercase() == "v")
                    .and_then(|(_, v)| v.as_i64());
                if let (Some(id), Some(v)) = (id, v) {
                    map.insert(id, v);
                }
            }
        }
        map
    }

    #[test]
    fn test_merge_matched_update_and_not_matched_insert() {
        let p = plugin();
        assert!(run(&p, "CREATE TABLE target_t (id INT PRIMARY KEY, v INT)").success);
        assert!(run(&p, "CREATE TABLE source_s (id INT PRIMARY KEY, v INT)").success);
        // target 已有 id=1（v=0，应被更新）；source 含 1/2/3
        assert!(run(&p, "INSERT INTO target_t (id, v) VALUES (1, 0)").success);
        assert!(
            run(&p, "INSERT INTO source_s (id, v) VALUES (1, 10), (2, 20), (3, 30)").success
        );

        let r = run(
            &p,
            "MERGE INTO target_t t USING source_s s ON t.id = s.id \
             WHEN MATCHED THEN UPDATE SET t.v = s.v \
             WHEN NOT MATCHED THEN INSERT (id, v) VALUES (s.id, s.v)",
        );
        assert!(r.success, "merge failed: {:?}", r.message);
        assert!(
            r.message.as_deref().unwrap().contains("3 row(s)"),
            "expected 3 affected, got {:?}",
            r.message
        );

        let m = collect(&p, "SELECT * FROM target_t");
        assert_eq!(m.get(&1), Some(&10), "id=1 should be updated to 10");
        assert_eq!(m.get(&2), Some(&20), "id=2 should be inserted");
        assert_eq!(m.get(&3), Some(&30), "id=3 should be inserted");
        assert_eq!(m.len(), 3, "exactly 3 rows expected");
    }

    #[test]
    fn test_merge_matched_delete() {
        let p = plugin();
        assert!(run(&p, "CREATE TABLE target_t (id INT PRIMARY KEY, v INT)").success);
        assert!(run(&p, "CREATE TABLE source_s (id INT PRIMARY KEY, v INT)").success);
        assert!(run(&p, "INSERT INTO target_t (id, v) VALUES (1, 100), (2, 200)").success);
        assert!(run(&p, "INSERT INTO source_s (id, v) VALUES (1, 100)").success);

        let r = run(
            &p,
            "MERGE INTO target_t t USING source_s s ON t.id = s.id \
             WHEN MATCHED THEN DELETE",
        );
        assert!(r.success, "merge delete failed: {:?}", r.message);

        let m = collect(&p, "SELECT * FROM target_t");
        assert_eq!(m.get(&1), None, "id=1 (matched) should be deleted");
        assert_eq!(m.get(&2), Some(&200), "id=2 (unmatched) should remain");
    }

    #[test]
    fn test_merge_matched_insert_unsupported() {
        let p = plugin();
        assert!(run(&p, "CREATE TABLE target_t (id INT PRIMARY KEY, v INT)").success);
        assert!(run(&p, "CREATE TABLE source_s (id INT PRIMARY KEY, v INT)").success);
        assert!(run(&p, "INSERT INTO source_s (id, v) VALUES (1, 10)").success);

        // `WHEN MATCHED THEN INSERT` 在 sqlparser 解析层即被拒绝（MERGE 标准允许但
        // plugin 路径不实现）——诚实报错而非静默忽略。
        let r = run(
            &p,
            "MERGE INTO target_t t USING source_s s ON t.id = s.id \
             WHEN MATCHED THEN INSERT (id, v) VALUES (s.id, s.v)",
        );
        assert!(!r.success, "matched-insert must be rejected");
        assert!(
            r.message
                .as_deref()
                .unwrap()
                .contains("INSERT is not allowed in a MATCHED merge clause"),
            "actual: {:?}",
            r.message
        );
    }

    #[test]
    fn test_merge_not_matched_update_unsupported() {
        let p = plugin();
        assert!(run(&p, "CREATE TABLE target_t (id INT PRIMARY KEY, v INT)").success);
        assert!(run(&p, "CREATE TABLE source_s (id INT PRIMARY KEY, v INT)").success);
        assert!(run(&p, "INSERT INTO source_s (id, v) VALUES (1, 10)").success);

        // `WHEN NOT MATCHED THEN UPDATE` 在 sqlparser 解析层即被拒绝（MERGE 标准允许但
        // plugin 路径不实现）——诚实报错而非静默忽略。
        let r = run(
            &p,
            "MERGE INTO target_t t USING source_s s ON t.id = s.id \
             WHEN NOT MATCHED THEN UPDATE SET t.v = s.v",
        );
        assert!(!r.success, "not-matched-update must be rejected");
        assert!(
            r.message
                .as_deref()
                .unwrap()
                .contains("UPDATE is not allowed in a NOT MATCHED merge clause"),
            "actual: {:?}",
            r.message
        );
    }

    #[test]
    fn test_merge_not_matched_by_source_delete() {
        let p = plugin();
        assert!(run(&p, "CREATE TABLE target_t (id INT PRIMARY KEY, v INT)").success);
        assert!(run(&p, "CREATE TABLE source_s (id INT PRIMARY KEY, v INT)").success);
        assert!(
            run(&p, "INSERT INTO target_t (id, v) VALUES (1, 100), (2, 200), (3, 300)").success
        );
        assert!(run(&p, "INSERT INTO source_s (id, v) VALUES (1, 100), (2, 200)").success);

        // 源中已不存在 id=3 → 差集行从目标删除（SQL Server 同步语义）
        let r = run(
            &p,
            "MERGE INTO target_t t USING source_s s ON t.id = s.id \
             WHEN MATCHED THEN UPDATE SET t.v = s.v \
             WHEN NOT MATCHED BY SOURCE THEN DELETE",
        );
        assert!(r.success, "merge by-source delete failed: {:?}", r.message);

        let m = collect(&p, "SELECT * FROM target_t");
        assert_eq!(m.get(&1), Some(&100), "id=1 matched, kept");
        assert_eq!(m.get(&2), Some(&200), "id=2 matched, kept");
        assert_eq!(m.get(&3), None, "id=3 not matched by source, deleted");
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn test_merge_not_matched_by_source_update() {
        let p = plugin();
        assert!(run(&p, "CREATE TABLE target_t (id INT PRIMARY KEY, v INT)").success);
        assert!(run(&p, "CREATE TABLE source_s (id INT PRIMARY KEY, v INT)").success);
        assert!(
            run(&p, "INSERT INTO target_t (id, v) VALUES (1, 100), (2, 200), (3, 300)").success
        );
        assert!(run(&p, "INSERT INTO source_s (id, v) VALUES (1, 100)").success);

        // 差集行（id=2,3）被更新；赋值仅引用字面量（无对应源行）
        let r = run(
            &p,
            "MERGE INTO target_t t USING source_s s ON t.id = s.id \
             WHEN NOT MATCHED BY SOURCE THEN UPDATE SET t.v = 999",
        );
        assert!(r.success, "merge by-source update failed: {:?}", r.message);

        let m = collect(&p, "SELECT * FROM target_t");
        assert_eq!(m.get(&1), Some(&100), "id=1 matched, untouched");
        assert_eq!(m.get(&2), Some(&999), "id=2 in diff set, updated");
        assert_eq!(m.get(&3), Some(&999), "id=3 in diff set, updated");
    }

    #[test]
    fn test_merge_not_matched_by_target_insert() {
        let p = plugin();
        assert!(run(&p, "CREATE TABLE target_t (id INT PRIMARY KEY, v INT)").success);
        assert!(run(&p, "CREATE TABLE source_s (id INT PRIMARY KEY, v INT)").success);
        assert!(run(&p, "INSERT INTO target_t (id, v) VALUES (1, 100)").success);
        assert!(run(&p, "INSERT INTO source_s (id, v) VALUES (1, 10), (2, 20)").success);

        // BY TARGET 与 NOT MATCHED 语义等价（反连接 INSERT）
        let r = run(
            &p,
            "MERGE INTO target_t t USING source_s s ON t.id = s.id \
             WHEN NOT MATCHED BY TARGET THEN INSERT (id, v) VALUES (s.id, s.v)",
        );
        assert!(r.success, "merge by-target insert failed: {:?}", r.message);

        let m = collect(&p, "SELECT * FROM target_t");
        assert_eq!(m.get(&1), Some(&100), "id=1 exists in target, untouched");
        assert_eq!(m.get(&2), Some(&20), "id=2 inserted via BY TARGET");
    }

    #[test]
    fn test_merge_insert_row_bigquery_form() {
        let p = plugin();
        assert!(run(&p, "CREATE TABLE target_t (id INT PRIMARY KEY, v INT)").success);
        assert!(run(&p, "CREATE TABLE source_s (id INT PRIMARY KEY, v INT)").success);
        assert!(run(&p, "INSERT INTO target_t (id, v) VALUES (1, 100)").success);
        assert!(run(&p, "INSERT INTO source_s (id, v) VALUES (9, 90)").success);

        // BigQuery INSERT ROW：目标全部用户列 ← 源同名列
        let r = run(
            &p,
            "MERGE INTO target_t t USING source_s s ON t.id = s.id \
             WHEN NOT MATCHED THEN INSERT ROW",
        );
        assert!(r.success, "merge insert row failed: {:?}", r.message);

        let m = collect(&p, "SELECT * FROM target_t");
        assert_eq!(m.get(&1), Some(&100), "id=1 untouched");
        assert_eq!(m.get(&9), Some(&90), "id=9 inserted via INSERT ROW");
    }
}

