//! `PksSqlRouter` — DSQP / DataFusion 双路由（核心设计）+ 执行缓存。
//!
//! 路由规则（docs/plan-datafusion-integration.md §2.3）：
//! 0. **执行缓存命中**（复杂查询重复执行）→ 直接返回缓存结果，跳过 DataFusion。
//! 1. 尝试转译为 DSQP；**成功**（简单 CRUD）→ [`PksDb::execute_async`] DSQP 直译路径。
//! 2. **转译失败**（JOIN/子查询/聚合等）→ DataFusion 执行，**结果写入执行缓存**。
//!
//! 存储与查询解耦：DSQP 与 DataFusion 都只通过 `PksDb` 公开访问器读写，互不侵入。
//! 执行缓存仅作用于复杂（DataFusion）路径；简单查询由引擎自身 `CacheManager` 负责。

use crate::datafusion::cache::DataFusionCache;
use crate::datafusion::context::PksSessionContext;
use crate::engine::PksDb;
use crate::protocol::DsqpResponse;
use datafusion::arrow::record_batch::RecordBatch;
use std::sync::Arc;
use thiserror::Error;

/// 路由执行结果：标记走了哪条路径，便于上层处理与观测。
#[derive(Debug)]
pub enum RouteResult {
    /// 走了 DSQP 直译路径（简单查询）。
    Dsqp(DsqpResponse),
    /// 走了 DataFusion 路径（复杂查询：JOIN/子查询/聚合等）。
    DataFusion(Vec<RecordBatch>),
    /// 命中执行缓存（复杂查询重复执行，跳过 DataFusion）。
    DataFusionCacheHit(Vec<RecordBatch>),
}

/// 路由执行错误。
#[derive(Debug, Error)]
pub enum RouterError {
    #[error("DSQP 执行失败: {0}")]
    Dsqp(#[from] crate::error::PksError),
    #[error("DataFusion 执行失败: {0}")]
    DataFusion(#[from] datafusion::common::DataFusionError),
}

/// DSQP / DataFusion 双路由器。
pub struct PksSqlRouter {
    db: Arc<PksDb>,
    ctx: PksSessionContext,
    cache: DataFusionCache,
}

impl PksSqlRouter {
    pub fn new(db: Arc<PksDb>) -> Self {
        let ctx = PksSessionContext::new(&db);
        Self {
            db,
            ctx,
            cache: DataFusionCache::new(),
        }
    }

    /// 自定义执行缓存参数（TTL 秒 / 最大条目数）。
    pub fn with_cache_config(mut self, ttl_secs: u64, max_entries: u64) -> Self {
        self.cache = DataFusionCache::with_config(ttl_secs, max_entries);
        self
    }

    /// 访问执行缓存（用于失效/观测，如 Phase 3 的 DELETE 事件失效）。
    pub fn cache(&self) -> &DataFusionCache {
        &self.cache
    }

    /// 执行 SQL 并返回 JSON 行（统一 DSQP 与 DataFusion 两种结果，供 HTTP/外部消费）。
    ///
    /// - DSQP 结果：`DsqpResponse.data`（已是 `HashMap`）→ JSON 对象。
    /// - DataFusion 结果：`RecordBatch` → JSON 行（`record_batches_to_rows`）。
    pub async fn execute_rows(&self, sql: &str) -> Result<Vec<serde_json::Value>, RouterError> {
        match self.execute(sql).await? {
            RouteResult::Dsqp(resp) => Ok(resp
                .data
                .into_iter()
                .map(|m| serde_json::Value::Object(m.into_iter().collect()))
                .collect()),
            RouteResult::DataFusion(batches) | RouteResult::DataFusionCacheHit(batches) => {
                Ok(crate::datafusion::arrow_conv::record_batches_to_rows(&batches))
            }
        }
    }

    /// 路由执行一条 SQL。
    ///
    /// - 简单 SQL（可转译 DSQP，含 UPDATE）→ [`RouteResult::Dsqp`]
    /// - 复杂 SQL（无法转译）→ [`RouteResult::DataFusion`]（首次）/ [`RouteResult::DataFusionCacheHit`]（命中）
    /// - 写/DDL 成功后自动失效相关表缓存
    ///
    /// **#3 优化**：SQL 只解析一次，AST 复用于复杂度判定 / 表名提取 / 写失效 / 转译
    /// （原先最多解析 4 次：转译 + 表名 + 失效 + DataFusion 内部）。
    pub async fn execute(&self, sql: &str) -> Result<RouteResult, RouterError> {
        // 0. 执行缓存命中（复杂查询重复）→ 直接返回，不解析
        if let Some(cached) = self.cache.get_execution(sql) {
            return Ok(RouteResult::DataFusionCacheHit((*cached).clone()));
        }
        // 1. 解析一次
        let parsed = crate::sql_compat::parser::parse_sql(sql).ok();
        let stmt = parsed
            .as_ref()
            .and_then(|s| if s.len() == 1 { Some(&s[0]) } else { None });

        // 2. 从同一 AST 预计算写/DDL 失效范围
        let write_scope = stmt.and_then(write_invalidation_for_stmt);

        // 3. 路由执行（简单→DSQP，复杂/失败→DataFusion）
        let result = self.route(sql, stmt).await?;

        // 4. 写/DDL 成功 → 失效（无重复解析）
        self.apply_invalidation(write_scope);
        Ok(result)
    }

    /// 路由内核：简单查询（含 UPDATE 等可转译写）→ DSQP 转译执行；否则 DataFusion 兜底 + 写缓存。
    async fn route(
        &self,
        sql: &str,
        stmt: Option<&sqlparser::ast::Statement>,
    ) -> Result<RouteResult, RouterError> {
        // 简单查询 → 尝试 DSQP 转译
        if let Some(stmt) = stmt {
            if !is_complex_statement(stmt) {
                if let Ok(req) =
                    crate::sql_compat::translator::translate_statement_to_dsqp(stmt.clone())
                {
                    let resp = self.db.execute_async(req).await?;
                    return Ok(RouteResult::Dsqp(resp));
                }
            }
        }
        // 复杂查询 / 转译失败 / 解析失败 → DataFusion
        let tables = stmt.map(statement_table_names).unwrap_or_default();
        let batches = self.ctx.sql(sql).await?;
        self.cache
            .put_execution(sql, Arc::new(batches.clone()), &tables);
        Ok(RouteResult::DataFusion(batches))
    }

    /// 按 SQL 内容失效缓存（Phase 3）。
    ///
    /// - 数据写（INSERT/UPDATE/DELETE）→ 失效涉及表的缓存条目
    /// - DDL（CREATE/ALTER/DROP/TRUNCATE）→ 清空全部缓存（schema 变更影响全局）
    /// - 读 SQL → no-op
    ///
    /// **应用直写 `PksDb`（不经 router）后应调用此方法**，保证缓存一致性；
    /// 否则依赖 TTL 自然过期（安全网）。
    pub fn invalidate_for_sql(&self, sql: &str) {
        let stmt = crate::sql_compat::parser::parse_sql(sql)
            .ok()
            .and_then(|mut s| if s.len() == 1 { s.pop() } else { None });
        self.apply_invalidation(stmt.as_ref().and_then(write_invalidation_for_stmt));
    }

    /// 应用失效范围（execute / invalidate_for_sql 共用）。
    fn apply_invalidation(&self, scope: Option<InvalidationScope>) {
        match scope {
            Some(InvalidationScope::Tables(ts)) => {
                for t in &ts {
                    self.cache.invalidate_table(t);
                }
            }
            Some(InvalidationScope::All) => self.cache.invalidate_all(),
            None => {}
        }
    }
}

/// 提取 SELECT 涉及的全部表名（FROM 主表 + JOIN 表），供执行缓存按表失效。
/// 直接消费已解析的 AST（#3：避免重复解析）。
fn statement_table_names(stmt: &sqlparser::ast::Statement) -> Vec<String> {
    use sqlparser::ast::{SetExpr, Statement};
    let Statement::Query(query) = stmt else {
        return Vec::new();
    };
    let mut tables = Vec::new();
    if let SetExpr::Select(select) = &*query.body {
        for twj in &select.from {
            collect_table(&twj.relation, &mut tables);
            for join in &twj.joins {
                collect_table(&join.relation, &mut tables);
            }
        }
    }
    tables
}

/// 从单个 TableFactor 收集表名（去掉 schema 前缀，仅保留表名）。
fn collect_table(tf: &sqlparser::ast::TableFactor, out: &mut Vec<String>) {
    if let sqlparser::ast::TableFactor::Table { name, .. } = tf {
        out.push(leaf_name(name));
    }
}

/// ObjectName → 去掉 schema 前缀的叶子表名。
fn leaf_name(name: &sqlparser::ast::ObjectName) -> String {
    let full = crate::sql_compat::parser::extract_object_name(name);
    full.rsplit_once('.').map(|(_, b)| b.to_string()).unwrap_or(full)
}

// ===== Phase 3：写/DDL 失效 =====

/// 失效范围：数据写→涉及表；DDL→全部。
enum InvalidationScope {
    Tables(Vec<String>),
    All,
}

/// 判定写/DDL 的失效范围（直接消费 AST，#3：避免重复解析）。读 SQL 返回 `None`。
fn write_invalidation_for_stmt(stmt: &sqlparser::ast::Statement) -> Option<InvalidationScope> {
    use sqlparser::ast::{FromTable, Statement, TableObject};
    match stmt {
        Statement::Insert(ins) => {
            let tables = match &ins.table {
                TableObject::TableName(name) => vec![leaf_name(name)],
                _ => vec![],
            };
            Some(InvalidationScope::Tables(tables))
        }
        Statement::Update(upd) => {
            let mut tables = Vec::new();
            collect_table(&upd.table.relation, &mut tables);
            Some(InvalidationScope::Tables(tables))
        }
        Statement::Delete(del) => {
            // 优先用 DELETE 显式声明的表名；否则从 FROM 子句取
            let mut tables: Vec<String> = del.tables.iter().map(leaf_name).collect();
            if tables.is_empty() {
                match &del.from {
                    FromTable::WithFromKeyword(twj) | FromTable::WithoutKeyword(twj) => {
                        for t in twj {
                            collect_table(&t.relation, &mut tables);
                        }
                    }
                }
            }
            Some(InvalidationScope::Tables(tables))
        }
        // DDL / TRUNCATE：schema 或全表变化 → 失效全部
        Statement::CreateTable(_)
        | Statement::AlterTable(_)
        | Statement::Drop { .. }
        | Statement::Truncate(_) => Some(InvalidationScope::All),
        _ => None, // 读
    }
}

/// 判断 SQL 语句是否"复杂"（DSQP 无法正确处理，需兜底 DataFusion）。
///
/// 检测：JOIN / 多表 FROM / GROUP BY / HAVING / 投影含函数（聚合等）/ 子查询 / UNION 等集合运算。
fn is_complex_statement(stmt: &sqlparser::ast::Statement) -> bool {
    use sqlparser::ast::{GroupByExpr, SetExpr, Statement};
    let Statement::Query(query) = stmt else {
        return false; // INSERT/UPDATE/DELETE 由转译器处理
    };
    // CTE（WITH ...）→ DataFusion
    if query.with.is_some() {
        return true;
    }
    match &*query.body {
        SetExpr::Select(select) => {
            // JOIN / 多表 FROM
            if select.from.iter().any(|twj| !twj.joins.is_empty()) || select.from.len() > 1 {
                return true;
            }
            // DISTINCT —— DSQP 转译器不处理去重，交 DataFusion
            if select.distinct.is_some() {
                return true;
            }
            // GROUP BY
            match &select.group_by {
                GroupByExpr::Expressions(e, _) if !e.is_empty() => return true,
                GroupByExpr::All(_) => return true,
                _ => {}
            }
            // HAVING
            if select.having.is_some() {
                return true;
            }
            // 投影含函数调用（聚合 / 窗口函数也是 Expr::Function）→ DSQP 不支持
            if select.projection.iter().any(proj_has_function) {
                return true;
            }
            // WHERE 含子查询（IN (SELECT...) / EXISTS / (SELECT...)）→ DataFusion
            if select
                .selection
                .as_ref()
                .is_some_and(expr_has_subquery)
            {
                return true;
            }
            false
        }
        SetExpr::Query(_) | SetExpr::SetOperation { .. } => true, // 子查询 / UNION/INTERSECT/EXCEPT
        _ => false,
    }
}

/// 表达式是否含子查询（递归 BinaryOp/UnaryOp/Nested）。
fn expr_has_subquery(e: &sqlparser::ast::Expr) -> bool {
    use sqlparser::ast::Expr;
    match e {
        Expr::Subquery(_) | Expr::Exists { .. } | Expr::InSubquery { .. } => true,
        Expr::BinaryOp { left, right, .. } => {
            expr_has_subquery(left) || expr_has_subquery(right)
        }
        Expr::UnaryOp { expr, .. } => expr_has_subquery(expr),
        Expr::Nested(e) => expr_has_subquery(e),
        _ => false,
    }
}

/// 投影项是否包含函数调用。
fn proj_has_function(item: &sqlparser::ast::SelectItem) -> bool {
    use sqlparser::ast::SelectItem;
    match item {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
            expr_has_function(e)
        }
        _ => false,
    }
}

/// 表达式是否包含函数调用（递归 BinaryOp 两边）。
fn expr_has_function(e: &sqlparser::ast::Expr) -> bool {
    use sqlparser::ast::Expr;
    match e {
        Expr::Function(_) => true,
        Expr::BinaryOp { left, right, .. } => expr_has_function(left) || expr_has_function(right),
        _ => false,
    }
}
