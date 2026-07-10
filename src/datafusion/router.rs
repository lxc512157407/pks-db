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
use crate::protocol::{DsqpRequest, DsqpResponse};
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

    /// 路由执行一条 SQL。
    ///
    /// - 简单 SQL（可转译 DSQP）→ [`RouteResult::Dsqp`]
    /// - 复杂 SQL（无法转译）→ [`RouteResult::DataFusion`]（首次）/ [`RouteResult::DataFusionCacheHit`]（命中）
    /// - 写/DDL 成功后自动失效相关表缓存（Phase 3 事件失效）
    pub async fn execute(&self, sql: &str) -> Result<RouteResult, RouterError> {
        let result = self.execute_inner(sql).await?;
        // Phase 3：写/DDL 执行成功 → 失效相关缓存（读 SQL 为 no-op）。
        // 经 router 的写（如 UPDATE）在此自动失效；外部直写 PksDb 后应显式调用 invalidate_for_sql。
        self.invalidate_for_sql(sql);
        Ok(result)
    }

    /// 路由执行内核（缓存查询 → DSQP → DataFusion 兜底 + 写缓存）。
    async fn execute_inner(&self, sql: &str) -> Result<RouteResult, RouterError> {
        // 0. 执行缓存命中（复杂查询重复）→ 直接返回
        if let Some(cached) = self.cache.get_execution(sql) {
            return Ok(RouteResult::DataFusionCacheHit((*cached).clone()));
        }
        // 1. 尝试 DSQP 路径（简单查询/写）
        if let Some(req) = self.try_translate_dsqp(sql) {
            let resp = self.db.execute_async(req).await?;
            return Ok(RouteResult::Dsqp(resp));
        }
        // 2. 复杂查询 → DataFusion 执行 + 写缓存（记录涉及的表，供失效）
        let tables = extract_table_names(sql);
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
        match write_invalidation(sql) {
            Some(InvalidationScope::Tables(ts)) => {
                for t in &ts {
                    self.cache.invalidate_table(t);
                }
            }
            Some(InvalidationScope::All) => self.cache.invalidate_all(),
            None => {}
        }
    }

    /// 尝试把 SQL 转译为 DSQP 请求；失败（复杂查询或解析错误）返回 `None`，触发 DataFusion 兜底。
    fn try_translate_dsqp(&self, sql: &str) -> Option<DsqpRequest> {
        let statements = crate::sql_compat::parser::parse_sql(sql).ok()?;
        // 仅处理单语句
        if statements.len() != 1 {
            return None;
        }
        let statement = statements.into_iter().next()?;
        // 复杂查询（JOIN/聚合/子查询/UNION 等）DSQP 无法正确处理 → 交 DataFusion。
        // （转译器对 JOIN 只取左表、对聚合当通配符，会静默丢失语义，故必须在转译前拦截。）
        if is_complex_statement(&statement) {
            return None;
        }
        crate::sql_compat::translator::translate_statement_to_dsqp(statement).ok()
    }
}

/// 提取 SQL 涉及的全部表名（FROM 主表 + JOIN 表），供执行缓存按表失效（Phase 3）。
/// 解析失败或无可识别表名时返回空 Vec。
fn extract_table_names(sql: &str) -> Vec<String> {
    use sqlparser::ast::{SetExpr, Statement, TableFactor};
    let Ok(statements) = crate::sql_compat::parser::parse_sql(sql) else {
        return Vec::new();
    };
    let mut tables = Vec::new();
    for stmt in &statements {
        if let Statement::Query(query) = stmt {
            if let SetExpr::Select(select) = &*query.body {
                for twj in &select.from {
                    collect_table(&twj.relation, &mut tables);
                    for join in &twj.joins {
                        collect_table(&join.relation, &mut tables);
                    }
                }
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

/// 解析 SQL，判定写/DDL 的失效范围。读 SQL 返回 `None`。
fn write_invalidation(sql: &str) -> Option<InvalidationScope> {
    use sqlparser::ast::{FromTable, Statement, TableObject};
    let stmts = crate::sql_compat::parser::parse_sql(sql).ok()?;
    let stmt = stmts.into_iter().next()?;
    match &stmt {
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
    match &*query.body {
        SetExpr::Select(select) => {
            // JOIN / 多表 FROM
            if select.from.iter().any(|twj| !twj.joins.is_empty()) || select.from.len() > 1 {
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
            // 投影含函数调用（count/sum 等聚合）→ DSQP 不支持
            if select.projection.iter().any(proj_has_function) {
                return true;
            }
            false
        }
        SetExpr::Query(_) | SetExpr::SetOperation { .. } => true, // 子查询 / UNION/INTERSECT/EXCEPT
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
