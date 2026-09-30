//! 路由判定小面（自 router.rs 1:1 下沉）：DSQP 适配判定 / 索引命中 / 缓存失效。

use crate::datafusion::cache::DataFusionCache;
use crate::datafusion::context::PksSessionContext;
use crate::datafusion::foreign_provider::{ExternalSourceKind, ForeignTableMeta};
use crate::engine::PksDb;
use crate::protocol::DsqpResponse;
use datafusion::arrow::record_batch::RecordBatch;
use std::sync::Arc;
use thiserror::Error;
use super::super::router_utils::{
    extract_where_clause, write_invalidation_for_stmt,
};
use super::mask_conn_str;
use super::super::router_utils::InvalidationScope;
use super::{ForeignLocalizationInfo, PksSqlRouter, RouteResult, RouterError, ROW_THRESHOLD};

impl PksSqlRouter {

    /// 工作项1：成本感知仲裁，决定转译出的 DsqpRequest 是否走 DSQP 直译路径。
    ///
    /// - 命中 PK/indexed 等值 → `true`（DSQP 走 O(1) 点查或索引扫描，稳赢 DataFusion）
    /// - 表行数 < [`ROW_THRESHOLD`] → `true`（小表，DataFusion 优化器开销不划算）
    /// - 否则（大表无索引全扫）→ `false`（落到 DataFusion，避免潜在负优化）
    pub(crate) fn should_route_to_dsqp(&self, req: &crate::protocol::DsqpRequest) -> bool {
        // Upsert / BulkUpsert 只能由 DSQP 执行器处理（DataFusion 无对应语义）；
        // 表存在即放行（不存在时 executor 会给出 TableNotFound）。不受行数阈值影响——
        // upsert 走主键点查短路，大表同样 O(1)。
        if matches!(
            req.operation,
            crate::protocol::DsqpOperation::Upsert | crate::protocol::DsqpOperation::BulkUpsert
        ) {
            return self.db.get_entity(&req.table).is_some();
        }
        // 命中 PK/indexed 等值 → DSQP 稳赢，直接放行
        if self.filter_hits_index(req) {
            return true;
        }
        // 🔴 视图/CTE 误路由修复（2026-09-08，DuckDB 语料 catalog sweep 实锤）：
        // 表不存在于 entity_graph（视图只在 DataFusion catalog、CTE 甚至不落
        // catalog）时，下方 count().unwrap_or(0) 把它当"空小表"放行 DSQP，
        // executor verify_entity_table 一律 TableNotFound——视图查询本可在
        // DataFusion 执行。非 DSQP 表一律回退 DataFusion。
        if self.db.get_entity(&req.table).is_none() {
            return false;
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
    ///
    /// #3 索引 MVP：除 PAX `indexed` 字段外，亦识别 SQL `CREATE INDEX` 创建的二级索引列
    /// （`EntityDef.indexes`），使等值查询命中 SQL 索引列时同样走 DSQP 直译（走索引点查）。
    pub(crate) fn filter_hits_index(&self, req: &crate::protocol::DsqpRequest) -> bool {
        use std::collections::HashSet;
        let Some(entity) = self.db.get_entity(&req.table) else {
            return false;
        };
        let pk_name = entity.primary_key().map(|f| f.name.clone());
        let mut indexed: HashSet<String> = entity
            .indexed_fields()
            .iter()
            .map(|f| f.name.clone())
            .collect();
        // 纳入 SQL 二级索引覆盖的列
        indexed.extend(entity.indexed_columns());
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
    pub(crate) fn apply_invalidation(&self, scope: Option<InvalidationScope>) {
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
