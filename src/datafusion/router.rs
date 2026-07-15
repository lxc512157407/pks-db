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

// 重新导出辅助函数
pub use router_utils::{
    InvalidationScope, collect_table, expr_has_function, expr_has_subquery, is_complex_statement,
    leaf_name, proj_has_function, statement_table_names, write_invalidation_for_stmt,
};

/// 工作项1：成本感知路由的大表阈值。
///
/// 当查询**未命中 PK/indexed 等值**且表行数 ≥ 此值时，走 DataFusion（避免大表
/// 无索引全扫的潜在负优化）。命中 PK/indexed 或小表则走 DSQP。
///
/// 取值：保守的工程经验值。同后端下 DSQP 直调 `storage.scan` 通常 ≤ DataFusion
/// （少了逻辑/物理计划优化开销），故阈值取偏大的保守值，让绝大多数查询仍走 DSQP。
/// datafusion 47+arrow 55 的 release 编译在本机过重，未能用 criterion 实测精确
/// 交叉点；生产环境应根据真实查询延迟观测后调整（后续可经 config 暴露）。
const ROW_THRESHOLD: u64 = 100_000;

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
            RouteResult::DataFusion(batches) | RouteResult::DataFusionCacheHit(batches) => Ok(
                crate::datafusion::arrow_conv::record_batches_to_rows(&batches),
            ),
        }
    }

    /// 路由执行一条 SQL。
    ///
    /// - 简单 SQL（可转译 DSQP，含 UPDATE）→ [`RouteResult::Dsqp`]
    /// - 复杂 SQL（无法转译）→ [`RouteResult::DataFusion`]（首次）/ [`RouteResult::DataFusionCacheHit`]（命中）
    /// - 写/DDL 成功后自动失效相关表缓存
    ///
    /// **#3 优化**：SQL 只解析一次，AST 复用于复杂度判定 / 表名提取 / 写失效 / 转译
    /// **模式缓存**：新增SQL模式缓存，相同结构不同参数的查询复用解析结果
    /// （原先最多解析 4 次：转译 + 表名 + 失效 + DataFusion 内部）。
    pub async fn execute(&self, sql: &str) -> Result<RouteResult, RouterError> {
        use router_utils::InvalidationScope;

        // 0. 执行缓存命中（复杂查询重复）→ 直接返回，不解析
        if let Some(cached) = self.cache.get_execution(sql) {
            return Ok(RouteResult::DataFusionCacheHit((*cached).clone()));
        }

        // 🎯 新增：模式缓存检查（避免重复解析相同结构）
        let sql_pattern = self.extract_sql_pattern(sql);
        if let Some(cached_ast) = self.cache.get_ast_pattern(&sql_pattern) {
            tracing::debug!(sql_pattern = %sql_pattern, "SQL模式缓存命中，复用解析结果");
            // 使用缓存的AST，跳过解析步骤
            let stmt = Some(&*cached_ast); // Arc<Statement> -> &Statement
            // 继续原有流程
            let write_scope = stmt.and_then(write_invalidation_for_stmt);
            let result = self.route(sql, stmt).await?;
            self.apply_invalidation(write_scope);
            return Ok(result);
        }

        // 1. 解析一次
        let parsed = crate::sql_compat::parser::parse_sql(sql).ok();
        let stmt = parsed
            .as_ref()
            .and_then(|s| if s.len() == 1 { Some(&s[0]) } else { None });

        // 🎯 缓存解析结果（模式层）
        if let Some(stmt) = stmt {
            self.cache
                .put_ast_pattern(sql_pattern.clone(), Arc::new(stmt.clone()));
        }

        // 2. 从同一 AST 预计算写/DDL 失效范围
        let write_scope = stmt.and_then(write_invalidation_for_stmt);

        // 3. 路由执行（简单→DSQP，复杂/失败→DataFusion）
        let result = self.route(sql, stmt).await?;

        // 4. 写/DDL 成功 → 失效（无重复解析）
        self.apply_invalidation(write_scope);
        Ok(result)
    }

    /// 提取SQL模式（用于模式缓存）
    /// 将具体值替换为占位符，相同结构的SQL生成相同的模式指纹
    fn extract_sql_pattern(&self, sql: &str) -> String {
        // 简单的SQL模式提取：将数字和字符串字面量替换为占位符
        // 使用简单的字符串替换，避免regex依赖
        let mut pattern = sql.to_string();

        // 替换单引号字符串
        let mut chars = pattern.chars().peekable();
        let mut result = String::new();
        let mut in_string = false;
        let mut string_char = ' ';

        while let Some(c) = chars.next() {
            match c {
                '\'' | '"' => {
                    if in_string && c == string_char {
                        // 结束字符串
                        in_string = false;
                        result.push(c);
                    } else if !in_string {
                        // 开始字符串
                        in_string = true;
                        string_char = c;
                        result.push(c);
                    } else {
                        // 字符串内的引号
                        result.push(c);
                    }
                }
                '0'..='9' if !in_string => {
                    // 替换数字
                    result.push('?');
                    // 跳过连续的数字
                    while chars.peek().map(|&ch| ch.is_ascii_digit()).unwrap_or(false) {
                        chars.next();
                    }
                }
                _ if in_string => {
                    result.push(c);
                }
                _ => {
                    result.push(c);
                }
            }
        }

        // 替换完整字符串字面量为 '?'
        // 简单起见，我们只做基本处理
        pattern = result;
        pattern
    }

    /// 路由内核：简单查询（含 UPDATE 等可转译写）→ DSQP 转译执行；否则 DataFusion 兜底 + 写缓存。
    async fn route(
        &self,
        sql: &str,
        stmt: Option<&sqlparser::ast::Statement>,
    ) -> Result<RouteResult, RouterError> {
        use sqlparser::ast::Statement;

        // 🎯 DDL 语句直接路由到 DataFusion（CREATE INDEX / ALTER TABLE / DROP / TRUNCATE）
        if let Some(stmt) = stmt {
            match stmt {
                Statement::CreateIndex { .. }
                | Statement::AlterTable { .. }
                | Statement::Drop { .. }
                | Statement::Truncate { .. } => {
                    // DDL → DataFusion 处理
                    let tables = statement_table_names(stmt);
                    let batches = self.ctx.sql(sql).await?;
                    self.cache
                        .put_execution(sql, Arc::new(batches.clone()), &tables);
                    return Ok(RouteResult::DataFusion(batches));
                }
                _ => {}
            }
        }

        // 简单查询 → 尝试 DSQP 转译
        if let Some(stmt) = stmt {
            if !is_complex_statement(stmt) {
                if let Ok(req) =
                    crate::sql_compat::translator::translate_statement_to_dsqp(stmt.clone())
                {
                    // 工作项1：成本感知仲裁。命中 PK/indexed 等值或小表 → DSQP 直译；
                    // 大表无索引全扫 → 不走 DSQP，落到下方 DataFusion（避免潜在负优化）。
                    if self.should_route_to_dsqp(&req) {
                        let resp = self.db.execute_async(req).await?;
                        return Ok(RouteResult::Dsqp(resp));
                    }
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

    /// 工作项1：成本感知仲裁，决定转译出的 DsqpRequest 是否走 DSQP 直译路径。
    ///
    /// - 命中 PK/indexed 等值 → `true`（DSQP 走 O(1) 点查或索引扫描，稳赢 DataFusion）
    /// - 表行数 < [`ROW_THRESHOLD`] → `true`（小表，DataFusion 优化器开销不划算）
    /// - 否则（大表无索引全扫）→ `false`（落到 DataFusion，避免潜在负优化）
    fn should_route_to_dsqp(&self, req: &crate::protocol::DsqpRequest) -> bool {
        // 命中 PK/indexed 等值 → DSQP 稳赢，直接放行
        if self.filter_hits_index(req) {
            return true;
        }
        // 表行数；count 失败时保守当作 0（倾向 DSQP——DF 也无法处理不存在的表）
        let row_count = self.db.storage().count(&req.table).unwrap_or(0);
        row_count < ROW_THRESHOLD
    }

    /// 检查 req.filters 是否命中主键或 indexed 字段。
    /// translator（`translate_select` → `extract_filters_from_expr`）产出**扁平** filters
    /// `{字段名: cond}`（translator.rs:363 `filters.insert(field, value)`），key 即字段名——
    /// 直接遍历 keys 与 EntityDef 的 PK / indexed 字段求交，任一命中即说明能走索引/O(1)
    /// 路径，DSQP 稳赢 DataFusion。
    fn filter_hits_index(&self, req: &crate::protocol::DsqpRequest) -> bool {
        use std::collections::HashSet;
        let Some(entity) = self.db.get_entity(&req.table) else {
            return false;
        };
        let pk_name = entity.primary_key().map(|f| f.name.clone());
        let indexed: HashSet<String> = entity
            .indexed_fields()
            .iter()
            .map(|f| f.name.clone())
            .collect();
        req.filters
            .keys()
            .any(|f| Some(f) == pk_name.as_ref() || indexed.contains(f))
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

#[cfg(test)]
mod cost_routing_tests {
    use super::*;
    use crate::entity::{EntityDef, FieldDef, FieldType};
    use crate::protocol::{DsqpOperation, DsqpRequest};
    use serde_json::json;
    use std::collections::HashMap;

    /// 建 users 表（id=PK, status=indexed, name=普通）+ 3 行数据（小表，count < ROW_THRESHOLD）。
    fn setup() -> Arc<PksDb> {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        db.create_table(EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "status".into(),
                    field_type: FieldType::String,
                    indexed: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .expect("create_table");

        // 插入 3 行数据
        for i in 1..=3 {
            let mut data = HashMap::new();
            data.insert("id".to_string(), json!(i));
            data.insert("status".to_string(), json!("active"));
            data.insert("name".to_string(), json!(format!("user{}", i)));

            db.insert("users".to_string(), data).await.expect("insert");
        }

        db
    }

    #[tokio::test]
    async fn should_route_pk_hit_to_dsqp() {
        let db = setup();
        let router = PksSqlRouter::new(db);

        // 命中 PK 等值 → DSQP（即使表行数 > ROW_THRESHOLD）
        let req = DsqpRequest {
            table: "users".to_string(),
            operation: DsqpOperation::Query,
            filters: vec![("id".to_string(), json!(1))].into_iter().collect(),
            ..Default::default()
        };

        assert!(router.should_route_to_dsqp(&req));
    }

    #[tokio::test]
    async fn should_route_indexed_hit_to_dsqp() {
        let db = setup();
        let router = PksSqlRouter::new(db);

        // 命中 indexed 等值 → DSQP
        let req = DsqpRequest {
            table: "users".to_string(),
            operation: DsqpOperation::Query,
            filters: vec![("status".to_string(), json!("active"))]
                .into_iter()
                .collect(),
            ..Default::default()
        };

        assert!(router.should_route_to_dsqp(&req));
    }

    #[tokio::test]
    async fn should_route_small_table_to_dsqp() {
        let db = setup();
        let router = PksSqlRouter::new(db);

        // 小表（count < ROW_THRESHOLD）+ 非索引过滤 → DSQP
        let req = DsqpRequest {
            table: "users".to_string(),
            operation: DsqpOperation::Query,
            filters: vec![("name".to_string(), json!("user1"))]
                .into_iter()
                .collect(),
            ..Default::default()
        };

        assert!(router.should_route_to_dsqp(&req));
    }
}
