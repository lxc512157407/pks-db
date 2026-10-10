//! Item 4 DML 增强：plugin（pgwire/MCP）路径在 DSQP 转译器无法表达时的等价实现。
//!
//! 背景：plugin 路径只有 DSQP 执行层（无 DataFusion），而 router（HTTP /sql）路径
//! 经由 DataFusion `ctx.sql` 兜底复杂 DML。以下三种形态此前被转译器直接 `Err`
//! （"INSERT-SELECT not yet supported" / 非字面量赋值 / RETURNING 被忽略），现用
//! 引擎原语等价实现：
//!   - INSERT...SELECT：先执行 SELECT 源查询（引擎）→ 取回行 → 逐行映射为 INSERT。
//!   - UPDATE 列 = 表达式：先 SELECT 匹配行 → 逐行用 `pks_executor::sql_index_expr::
//!     eval_key` 对行求值 RHS → 按主键定位单行 UPDATE。
//!   - DELETE ... RETURNING：先 SELECT 投影捕获将被删行 → 再执行 DELETE → 返回捕获行。
//!
//! 边界：源 SELECT / 匹配 WHERE / RETURNING 投影受引擎查询能力限制（与 router 之外
//! 的纯 DSQP 路径一致）；超限或不可求值时返回 `success:false` 并附清晰原因，而非静默丢数据。

use crate::protocol::{DsqpOperation, DsqpRequest};
use crate::sql_compat::translator::{
    delete_table_name, extract_object_name, extract_table_from_table_with_joins,
    extract_target_column, insert_table_name, translate_statement_to_dsqp_with_schema,
};
use crate::{SqlCompatPlugin, SqlResponse};
use pks_executor::sql_index_expr::eval_key;
use serde_json::Value;
use sqlparser::ast::{
    Delete, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArguments, Insert,
    ObjectNamePart, SelectItem, SetExpr, Statement, TableFactor, TableWithJoins, Update,
};
use std::collections::HashMap;

impl SqlCompatPlugin {
    /// INSERT...SELECT：执行源 SELECT → 映射为 INSERT 写入目标表。
    ///
    /// 列对位语义（🔴 2026-10-01 修正）：**SQL 标准的位置对位是「SELECT 投影列序
    /// ↔ INSERT 目标列序」，跨语句成立；但引擎返回的行是 `HashMap`——键序不稳定
    /// 且跨行漂移，用 `rows[0].keys()` 当"投影序"逐行位置取值会把 A 行的 id 塞进
    /// B 行的 v（实测：`INSERT INTO dst(a,b) SELECT id,v FROM src` 静默产出
    /// `{id:-9, v:2}` 的错位行，CHECK 也随错位数据失真）。修法：从源查询 AST 的
    /// projection **显式提取列名序**作为权威 in_cols，行内**按列名**取值（HashMap
    /// 键序无关），只有 AST 拿不到显式列名（表达式投影）时回退单行首行键序并在
    /// 多行时不做跨行列序假设——按名对齐。

    /// plan61 §六.1（2026-10-08）：INSERT ... RETURNING——插入后按主键回读投影。
    ///
    /// 与 DELETE RETURNING（捕获式：先 SELECT 将删行再删）不同，INSERT 的行在
    /// 插入前不存在——用**回读式**：①从 VALUES 提取用户主键值（多行逐行提）；
    /// ②执行原 INSERT（复用基础转译器——它忽略 returning 产出纯 INSERT）；
    /// ③按主键逐行 `SELECT <投影> WHERE pk = v` 回读返回。
    ///
    /// 键提取的两种形态：
    /// - 有显式 PK 列值（INSERT 列单含 PK）：直接取；
    /// - 无 PK 值（自增/代理键分配）：INSERT 前取表 max(pk)，插入后回读
    ///   `pk > max` 的全部新行（单语句并发窗内本连接语义足够；批内多行同取）。
    ///
    /// 限制（诚实边界）：INSERT...SELECT 带 RETURNING 不经此路径（is_insert_select
    /// 先拦截）；无 PK 且无自增键的表拒绝（无法定位新行）。
    pub(crate) async fn handle_insert_returning(&self, insert: Insert) -> SqlResponse {
        let start = std::time::Instant::now();
        let table_name = match insert_table_name(&insert.table) {
            Ok(n) => n,
            Err(e) => return SqlResponse::error(format!("INSERT RETURNING: {e}")),
        };
        let returning = insert.returning.clone().unwrap_or_default();
        if returning.is_empty() {
            return SqlResponse::error("INSERT RETURNING requires a projection (e.g. RETURNING * or column list)".into());
        }
        // RETURNING 投影：通配符 → "*"，否则逐项拼接（DELETE RETURNING 同款）
        let proj_sql = if returning.iter().any(|i| {
            matches!(i, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _))
        }) {
            "*".to_string()
        } else {
            returning
                .iter()
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        };

        // 1) 主键列 + VALUES 行的 PK 值提取
        let pk_cols: Vec<String> = self
            .db
            .entity_graph_handle()
            .get(&table_name)
            .map(|e| {
                e.fields
                    .iter()
                    .filter(|f| f.primary_key)
                    .map(|f| f.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        // VALUES 行（多行逐行）；非 Values 源已被 is_insert_select 先拦（plugin 分发序）
        let values_rows: Vec<Vec<&Expr>> = match &insert.source {
            Some(q) => match q.body.as_ref() {
                SetExpr::Values(v) => v.rows.iter().map(|r| r.iter().collect()).collect(),
                _ => {
                    return SqlResponse::error(
                        "INSERT RETURNING with INSERT...SELECT source is not supported on the plugin path; use the HTTP /sql router path".into(),
                    )
                }
            },
            None => vec![],
        };
        let insert_cols: Vec<String> = insert.columns.iter().map(extract_object_name).collect();
        // 用户是否显式给了 PK 值（列单含 PK 列且每行该位有值）
        let pk_given = pk_cols.len() == 1
            && !insert_cols.is_empty()
            && values_rows.iter().all(|r| {
                insert_cols
                    .iter()
                    .position(|c| c == &pk_cols[0])
                    .is_some_and(|i| r.get(i).is_some())
            });
        // 显式 PK 场景：借用阶段物化各行的 PK 字面量（String），此后 insert 可 move
        // 进转译器不再被借用。
        let pk_literals: Vec<String> = if pk_given {
            let pk_idx = insert_cols.iter().position(|c| c == &pk_cols[0]).unwrap();
            values_rows
                .iter()
                .filter_map(|row| row.get(pk_idx))
                .map(|pk_expr| match pk_expr {
                    Expr::Value(v) => match &v.value {
                        sqlparser::ast::Value::Number(n, _) => n.clone(),
                        sqlparser::ast::Value::SingleQuotedString(s) => s.clone(),
                        _ => pk_expr.to_string(),
                    },
                    other => other.to_string(),
                })
                .collect()
        } else {
            Vec::new()
        };

        // 2) 无显式 PK 值：插入前捕获 max(pk)（自增/代理键定位新行的水位线）。
        //    ⚠️ plugin 路径 DSQP-only 无聚合——`SELECT max(...)` 翻译失败被静默
        //    吞成 0 曾致全表回读（3 测试实锤）。改：全表 scan 取 pk 列在 Rust
        //    侧求 max（行数有界场景可忍；语义精确不依赖聚合面）。
        let watermark = if !pk_given && pk_cols.len() == 1 {
            match self
                .run_select(&format!(
                    "SELECT {} FROM {}",
                    pk_cols[0], table_name
                ))
                .await
            {
                Ok(rows) => rows
                    .iter()
                    .filter_map(|r| r.get(&pk_cols[0]))
                    .filter_map(|v| v.as_i64())
                    .max()
                    .unwrap_or(0),
                Err(_) => 0,
            }
        } else {
            0
        };

        // 3) 执行原 INSERT（基础转译器忽略 returning，产出纯 INSERT 语义）
        let insert_req = match translate_statement_to_dsqp_with_schema(
            Statement::Insert { 0: insert },
            &self.schema_lookup(),
        ) {
            Ok(r) => r,
            Err(e) => {
                return SqlResponse::error(format!("INSERT RETURNING: translate insert failed: {e}"))
            }
        };
        match self.db.execute_async(insert_req).await {
            Ok(r) if r.status == "success" => {}
            Ok(r) => {
                return SqlResponse::error(
                    r.error.unwrap_or_else(|| "INSERT RETURNING: insert failed".into()),
                )
            }
            Err(e) => return SqlResponse::error(format!("INSERT RETURNING: insert failed: {e}")),
        }

        // 4) 回读：显式 PK 逐行精确回读（pk_literals 已物化，无借用）；
        //    水位线 WHERE pk > watermark（自增单调）
        let mut returned: Vec<HashMap<String, Value>> = Vec::new();
        if pk_given {
            for pk_lit in &pk_literals {
                let sel = format!(
                    "SELECT {} FROM {} WHERE {} = '{}'",
                    proj_sql, table_name, pk_cols[0], pk_lit
                );
                match self.run_select(&sel).await {
                    Ok(mut rows) => returned.append(&mut rows),
                    Err(e) => {
                        return SqlResponse::error(format!(
                            "INSERT RETURNING: readback failed: {e}"
                        ))
                    }
                }
            }
        } else if pk_cols.len() == 1 {
            let sel = format!(
                "SELECT {} FROM {} WHERE {} > {}",
                proj_sql, table_name, pk_cols[0], watermark
            );
            match self.run_select(&sel).await {
                Ok(mut rows) => returned.append(&mut rows),
                Err(e) => {
                    return SqlResponse::error(format!("INSERT RETURNING: readback failed: {e}"))
                }
            }
        } else {
            // 无 PK 表：本路径无法定位新行，诚实拒绝（DSQP Insert 响应不含行键清单）
            return SqlResponse::error(
                "INSERT RETURNING requires a primary key (explicit value or auto-increment); PK-less tables are not supported on the plugin path".into(),
            );
        }

        let n = returned.len();
        let rows: Vec<Value> = returned.into_iter().map(|m| serde_json::json!(m)).collect();
        SqlResponse {
            success: true,
            rows,
            message: Some(format!("INSERT RETURNING: {n} row(s) returned")),
            execution_time_us: Some(start.elapsed().as_micros() as u64),

            batch: None,
        }
    }
    pub(crate) async fn handle_insert_select(&self, insert: Insert) -> SqlResponse {
        let start = std::time::Instant::now();
        let table_name = match insert_table_name(&insert.table) {
            Ok(n) => n,
            Err(e) => return SqlResponse::error(format!("INSERT...SELECT: {e}")),
        };
        let target_cols: Vec<String> = insert.columns.iter().map(extract_object_name).collect();
        let source = match insert.source {
            Some(q) => *q,
            None => return SqlResponse::error("INSERT...SELECT: missing SELECT source".into()),
        };

        // 0) 从源查询 AST 提取投影列名序（权威 in_cols；表达式/通配符 → None 回退）
        let proj_cols: Option<Vec<String>> = source
            .body
            .as_select()
            .map(|sel| {
                let mut cols = Vec::new();
                let mut wildcard = false;
                for item in sel.projection.iter() {
                    match item {
                        SelectItem::UnnamedExpr(Expr::Identifier(id)) => {
                            cols.push(id.value.clone());
                        }
                        SelectItem::ExprWithAlias { alias, .. } => {
                            cols.push(alias.value.clone());
                        }
                        SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _) => {
                            wildcard = true;
                            break;
                        }
                        _ => {
                            // 表达式投影（如 SELECT v*2 FROM ...）：AST 无稳定输出名
                            wildcard = true;
                            break;
                        }
                    }
                }
                if wildcard || cols.is_empty() { None } else { Some(cols) }
            })
            .unwrap_or(None);

        // 1) 执行 SELECT 源查询（经引擎；复杂 SELECT 由引擎能力边界决定成败）
        let select_stmt = Statement::Query(Box::new(source));
        let select_req = match translate_statement_to_dsqp_with_schema(select_stmt, &self.schema_lookup()) {
            Ok(r) => r,
            Err(e) => {
                return SqlResponse::error(format!(
                    "INSERT...SELECT: translate source failed: {e}"
                ))
            }
        };
        let rows = match self.db.execute_async(select_req).await {
            Ok(r) if r.status == "success" => r.data,
            Ok(r) => {
                return SqlResponse::error(
                    r.error.unwrap_or_else(|| "INSERT...SELECT source query failed".into()),
                )
            }
            Err(e) => {
                return SqlResponse::error(format!("INSERT...SELECT: source execution failed: {e}"))
            }
        };

        if rows.is_empty() {
            return SqlResponse {
                success: true,
                rows: vec![],
                message: Some("INSERT...SELECT: 0 rows selected, nothing inserted".into()),
                execution_time_us: Some(start.elapsed().as_micros() as u64),
            
            batch: None,
            };
        }

        // 2) 决定列映射：in_cols 权威来源 = AST 投影列名；拿不到时（表达式/通配
        //    投影）回退首行键序（单行时安全；多行表达式投影本就有对位歧义，
        //    诚实接受首行序——与修复前行为一致，但修复后多行按名匹配不再错位）。
        let (out_cols, in_cols) = match (target_cols.is_empty(), &proj_cols) {
            // 无显式目标列：INSERT INTO t SELECT ... → 输出列名即目标列名（按名直插）
            (true, _) => {
                let c = proj_cols.clone().unwrap_or_else(|| rows[0].keys().cloned().collect());
                (c.clone(), c)
            }
            // 显式目标列 + AST 投影名可得：位置对位（SQL 标准语义），行内按名取值
            (false, Some(pcols)) => {
                if pcols.len() != target_cols.len() {
                    return SqlResponse::error(format!(
                        "INSERT...SELECT: column count mismatch (target {}, select {})",
                        target_cols.len(),
                        pcols.len()
                    ));
                }
                (target_cols.clone(), pcols.clone())
            }
            // 显式目标列 + 投影名不可得（表达式投影）：无法安全对位，诚实拒绝
            (false, None) => {
                return SqlResponse::error(
                    "INSERT...SELECT with expression projection and explicit column list is not supported on the plugin path (ambiguous column mapping); use the HTTP /sql router path".into(),
                )
            }
        };

        // 3) 逐行映射为 INSERT data：行内**按源列名**取值（HashMap 键序无关），
        //    out_cols[i] ← row[in_cols[i]]。
        let mut payload: Vec<HashMap<String, Value>> = Vec::with_capacity(rows.len());
        for row in &rows {
            let mut m = HashMap::new();
            for (i, tc) in out_cols.iter().enumerate() {
                if let Some(sk) = in_cols.get(i) {
                    if let Some(v) = row.get(sk) {
                        m.insert(tc.clone(), v.clone());
                    }
                }
            }
            payload.push(m);
        }

        let (operation, data) = if payload.len() == 1 {
            (DsqpOperation::Insert, serde_json::json!(payload[0]))
        } else {
            (DsqpOperation::BulkInsert, serde_json::json!(payload))
        };
        let req = DsqpRequest {
            operation,
            table: table_name.clone(),
            data,
            ..Default::default()
        };
        match self.db.execute_async(req).await {
            Ok(r) => SqlResponse {
                success: r.status == "success",
                rows: vec![],
                message: r.error.or_else(|| {
                    Some(format!("INSERT...SELECT: inserted {} row(s)", payload.len()))
                }),
                execution_time_us: Some(start.elapsed().as_micros() as u64),
            
            batch: None,
            },
            Err(e) => SqlResponse::error(format!("INSERT...SELECT: insert failed: {e}")),
        }
    }

    /// UPDATE 列 = 表达式（非字面量）：逐行求值 RHS → 按主键定位单行 UPDATE。
    pub(crate) async fn handle_update_expr(&self, update: Update) -> SqlResponse {
        let start = std::time::Instant::now();
        let table_name = match extract_table_from_table_with_joins(&update.table) {
            Ok(n) => n,
            Err(e) => return SqlResponse::error(format!("UPDATE: {e}")),
        };
        let where_sql = match &update.selection {
            Some(sel) => sel.to_string(),
            None => return SqlResponse::error("UPDATE must include a WHERE clause (to prevent full-table update)".into()),
        };

        // F-03② 表达式赋值路径的列存在性校验（plan62）：与直译路径
        // （translator entry.rs UPDATE 分支）同语义——SET 引用 schema 外列
        // 显式拒绝，而非 eval 后静默写偏。
        {
            let schema_cols = self
                .db
                .entity_graph_handle()
                .get(&table_name)
                .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>());
            let mut set_cols = std::collections::HashSet::new();
            for a in &update.assignments {
                match extract_target_column(&a.target) {
                    Ok(c) => {
                        set_cols.insert(c);
                    }
                    Err(e) => return SqlResponse::error(format!("UPDATE: {e}")),
                }
            }
            let data = serde_json::Map::from_iter(
                set_cols.into_iter().map(|c| (c, serde_json::Value::Null)),
            );
            if let Err(e) = crate::lib_impl::update_semantics::validate_update_columns(
                &table_name,
                &data,
                schema_cols.as_deref(),
            ) {
                return SqlResponse::error(e);
            }
        }

        // 1) 取匹配行（SELECT * FROM t WHERE <sel>）
        let select_sql = format!("SELECT * FROM {} WHERE {}", table_name, where_sql);
        let rows = match self.run_select(&select_sql).await {
            Ok(r) => r,
            Err(e) => return SqlResponse::error(format!("UPDATE: failed to fetch rows: {e}")),
        };
        if rows.is_empty() {
            return SqlResponse {
                success: true,
                rows: vec![],
                message: Some("UPDATE: 0 rows matched".into()),
                execution_time_us: Some(start.elapsed().as_micros() as u64),
            
            batch: None,
            };
        }

        // 2) 取主键列用于逐行定位（PK-less 表无法安全定位单行，明确报错）
        let pk_cols: Vec<String> = self
            .db
            .entity_graph_handle()
            .get(&table_name)
            .map(|e| {
                e.fields
                    .iter()
                    .filter(|f| f.primary_key)
                    .map(|f| f.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        if pk_cols.is_empty() {
            return SqlResponse::error(
                "UPDATE with expression assignment requires a primary key on the table (use the HTTP /sql router path for PK-less tables)".into(),
            );
        }

        // 3) 逐行求值 RHS 并定位更新
        let mut updated = 0usize;
        for row in &rows {
            let resolver = |col: &str| -> Option<Value> { row.get(col).cloned() };
            let mut data = HashMap::new();
            for a in &update.assignments {
                let col = match extract_target_column(&a.target) {
                    Ok(c) => c,
                    Err(e) => return SqlResponse::error(format!("UPDATE: {e}")),
                };
                let expr_str = a.value.to_string();
                match eval_key(&expr_str, &resolver) {
                    Some(v) => {
                        data.insert(col, v);
                    }
                    None => {
                        return SqlResponse::error(format!(
                            "UPDATE SET {col}: cannot evaluate expression '{expr_str}' for the row (unsupported expression form)"
                        ))
                    }
                }
            }
            // 按主键等值定位单行
            let mut filters = HashMap::new();
            for pk in &pk_cols {
                if let Some(v) = row.get(pk) {
                    filters.insert(pk.clone(), v.clone());
                }
            }
            let req = DsqpRequest {
                operation: DsqpOperation::Update,
                table: table_name.clone(),
                data: serde_json::json!(data),
                filters,
                ..Default::default()
            };
            match self.db.execute_async(req).await {
                Ok(r) if r.status == "success" => updated += 1,
                Ok(r) => {
                    return SqlResponse::error(r.error.unwrap_or_else(|| "UPDATE failed".into()))
                }
                Err(e) => return SqlResponse::error(format!("UPDATE: row update failed: {e}")),
            }
        }

        SqlResponse {
            success: true,
            rows: vec![],
            message: Some(format!("UPDATE: {updated} row(s) updated")),
            execution_time_us: Some(start.elapsed().as_micros() as u64),
        
        batch: None,
        }
    }

    /// DELETE ... RETURNING：先捕获将被删行 → 再执行 DELETE → 返回捕获行。
    pub(crate) async fn handle_delete_returning(&self, delete: Delete) -> SqlResponse {
        let start = std::time::Instant::now();
        let table_name = match delete_table_name(&delete.from) {
            Ok(n) => n,
            Err(e) => return SqlResponse::error(format!("DELETE RETURNING: {e}")),
        };
        let selection = delete.selection.clone();
        let returning = delete.returning.clone().unwrap_or_default();
        if returning.is_empty() {
            return SqlResponse::error("DELETE RETURNING requires a projection (e.g. RETURNING * or column list)".into());
        }
        let where_sql = match &selection {
            Some(sel) => format!(" WHERE {}", sel.to_string()),
            None => {
                return SqlResponse::error(
                    "DELETE RETURNING requires a WHERE clause (to prevent full-table deletion)".into(),
                )
            }
        };
        // RETURNING 投影：Wildcard → "*"，否则逐列 to_string 拼接
        let proj_sql = if returning.iter().any(|i| {
            matches!(i, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _))
        }) {
            "*".to_string()
        } else {
            returning
                .iter()
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let select_sql = format!("SELECT {} FROM {}{}", proj_sql, table_name, where_sql);

        // 1) 捕获将被删除的行
        let captured = match self.run_select(&select_sql).await {
            Ok(r) => r,
            Err(e) => return SqlResponse::error(format!("DELETE RETURNING: capture failed: {e}")),
        };

        // 2) 执行删除（translate_delete 忽略 returning，产出纯 DELETE）
        let del_req = match translate_statement_to_dsqp_with_schema(
            Statement::Delete { 0: delete },
            &self.schema_lookup(),
        ) {
            Ok(r) => r,
            Err(e) => return SqlResponse::error(format!("DELETE RETURNING: translate delete failed: {e}")),
        };
        match self.db.execute_async(del_req).await {
            Ok(r) if r.status == "success" => {}
            Ok(r) => {
                return SqlResponse::error(
                    r.error.unwrap_or_else(|| "DELETE RETURNING: delete failed".into()),
                )
            }
            Err(e) => return SqlResponse::error(format!("DELETE RETURNING: delete failed: {e}")),
        }

        // 3) 返回捕获行
        let rows: Vec<Value> = captured.into_iter().map(|m| serde_json::json!(m)).collect();
        let n = rows.len();
        SqlResponse {
            success: true,
            rows,
            message: Some(format!("DELETE RETURNING: {n} row(s) returned")),
            execution_time_us: Some(start.elapsed().as_micros() as u64),
        
        batch: None,
        }
    }

    /// 执行一条 SELECT 文本，返回行（Vec<HashMap<列名, 值>>）。
    pub(crate) async fn run_select(&self, sql: &str) -> Result<Vec<HashMap<String, Value>>, String> {
        let stmts = crate::sql_compat::parser::parse_sql(sql).map_err(|e| format!("parse failed: {e}"))?;
        let stmt = stmts.into_iter().next().ok_or("empty statement")?;
        let req = translate_statement_to_dsqp_with_schema(stmt, &self.schema_lookup())
            .map_err(|e| format!("translate failed: {e}"))?;
        let resp = self
            .db
            .execute_async(req)
            .await
            .map_err(|e| format!("exec failed: {e}"))?;
        if resp.status != "success" {
            return Err(resp.error.unwrap_or_else(|| "select failed".into()));
        }
        Ok(resp.data)
    }

    /// schema 列查询回调（与 execute 同源）：取表全部列名（含系统列）。
    fn schema_lookup(&self) -> impl Fn(&str) -> Option<Vec<String>> + '_ {
        let db = &self.db;
        move |table: &str| {
            db.entity_graph_handle()
                .get(table)
                .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
        }
    }
}

/// INSERT 源是否为 SELECT（而非 VALUES）。
pub(crate) fn is_insert_select(insert: &Insert) -> bool {
    match &insert.source {
        Some(q) => !matches!(q.body.as_ref(), SetExpr::Values(_)),
        None => false,
    }
}

/// 赋值 RHS 是否为字面量（字面量由基础转译器处理；其余走表达式求值路径）。
pub(crate) fn is_literal_expr(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Value(_)
            | Expr::TypedString(_)
            | Expr::UnaryOp {
                op: sqlparser::ast::UnaryOperator::Minus,
                ..
            }
    )
}

/// 检测 SELECT 是否需 DataFusion（聚合 / JOIN / 子查询）。
///
/// plugin 路径只有 DSQP 执行层、无 DataFusion，聚合/GROUP BY/JOIN/子查询这类查询
/// 无法在 plugin 路径求值，应交由 HTTP /sql router 路径（DataFusion 兜底）处理。
/// 此处做结构性探测，命中即返回清晰指引而非让转译器抛出晦涩错误。
pub(crate) fn is_complex_select(stmt: &Statement) -> bool {
    let mut found = false;
    if let Statement::Query(q) = stmt {
        // CTE（WITH ...）：DSQP 无递归/临时关系支持，必须交 DataFusion。
        if q.with.is_some() {
            found = true;
        }
        visit_set_expr(q.body.as_ref(), &mut found);
    }
    found
}

fn visit_set_expr(se: &SetExpr, found: &mut bool) {
    match se {
        SetExpr::Select(s) => {
            if s.having.is_some() {
                *found = true;
            }
            // DISTINCT：DSQP 行模型无去重语义（HashMap 键天然去重但
            // 不等于 SQL DISTINCT 语义，且多列/表达式去重无法表达），必须交 DataFusion。
            if s.distinct.is_some() {
                *found = true;
            }
            // FROM：JOIN / 派生表（子查询）
            // sqlparser 0.62: Select.from 直接是 Vec<TableWithJoins>
            let tables: &[TableWithJoins] = &s.from;
            for twj in tables {
                if !twj.joins.is_empty() {
                    *found = true;
                }
                if is_subquery_factor(&twj.relation) {
                    *found = true;
                }
                for j in &twj.joins {
                    if is_subquery_factor(&j.relation) {
                        *found = true;
                    }
                }
            }
            // 投影中的聚合函数（覆盖 SELECT k, COUNT(*) ... GROUP BY k 的常见形态）
            for item in &s.projection {
                if select_item_has_aggregate(item) {
                    *found = true;
                }
            }
            // WHERE 中的子查询
            if let Some(w) = &s.selection {
                visit_expr(w, found);
            }
        }
        SetExpr::Query(q) => visit_set_expr(q.body.as_ref(), found),
        SetExpr::SetOperation { left, right, .. } => {
            visit_set_expr(left, found);
            visit_set_expr(right, found);
        }
        _ => {}
    }
}

fn select_item_has_aggregate(item: &SelectItem) -> bool {
    match item {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
            expr_has_aggregate(e)
        }
        _ => false,
    }
}

fn expr_has_aggregate(e: &Expr) -> bool {
    let mut f = false;
    visit_expr(e, &mut f);
    f
}

fn visit_expr(e: &Expr, found: &mut bool) {
    match e {
        Expr::Subquery(q) => {
            *found = true;
            visit_set_expr(q.body.as_ref(), found);
        }
        Expr::AnyOp { right, .. } | Expr::AllOp { right, .. } => {
            *found = true;
            visit_expr(right, found);
        }
        Expr::Function(fu) => {
            // 窗口函数（OVER 子句）：DSQP 无窗口/分区语义，必须交 DataFusion。
            if fu.over.is_some() {
                *found = true;
            }
            if is_aggregate_func(fu) {
                *found = true;
            }
            if let FunctionArguments::List(list) = &fu.args {
                for fa in &list.args {
                    if let FunctionArg::Unnamed(FunctionArgExpr::Expr(e2)) = fa {
                        visit_expr(e2, found);
                    }
                }
            }
        }
        Expr::BinaryOp { left, right, .. } => {
            visit_expr(left, found);
            visit_expr(right, found);
        }
        Expr::UnaryOp { expr, .. } => visit_expr(expr, found),
        Expr::Nested(e2) => visit_expr(e2, found),
        Expr::Cast { expr, .. } => visit_expr(expr, found),
        _ => {}
    }
}

fn is_aggregate_func(fu: &Function) -> bool {
    let name = fu
        .name
        .0
        .last()
        .map(|p| match p {
            ObjectNamePart::Identifier(id) => id.value.to_ascii_lowercase(),
            _ => String::new(),
        })
        .unwrap_or_default();
    matches!(
        name.as_str(),
        "count" | "sum" | "avg" | "min" | "max" | "group_concat" | "string_agg" | "array_agg"
            | "json_agg" | "stddev" | "variance" | "median"
    )
}

fn is_subquery_factor(tf: &TableFactor) -> bool {
    matches!(tf, TableFactor::Derived { .. } | TableFactor::TableFunction { .. })
}
