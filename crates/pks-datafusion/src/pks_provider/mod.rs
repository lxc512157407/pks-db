//! `PksTableProvider` — 把 PKS 存储适配成 DataFusion 数据源。
//!
//! 实现 [`TableProvider`]，**读 + 写**消费 `StorageBackend`（通过 `PksDb::storage()` 访问器），
//! 不修改任何存储/执行核心。schema 取自 `EntityDef`；scan 全量行后交给 DataFusion 做投影/过滤/聚合。
//! `insert_into` / `update` / `delete_from` / `truncate` 把 DataFusion DML 落到 PKS 后端，
//! 让 `INSERT INTO t SELECT ...` 等"DSQP 转译不了的复杂写"也能工作（DataFusion 算 SELECT，
//! 本 provider 收 RecordBatch → 转 PKS 行 → storage.insert_many）。

use crate::datafusion::arrow_conv::{
    fields_to_schema, record_batches_to_pk_rows, record_batches_to_pk_rows_allow_null_pk,
    record_batches_to_pk_rows_nopk, NULL_PK_SENTINEL,
    rows_to_record_batch,
};
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::storage::pks_backend::{NumericOrStr, RangeBound};
use crate::storage::pks_backend::StorageBackend;
use pks_common::value::Row;
use async_trait::async_trait;
use datafusion::arrow::array::UInt64Array;
use datafusion::arrow::datatypes::{Field, Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::{DataFusionError, Result, Statistics};
use datafusion::datasource::MemTable;
use datafusion::logical_expr::dml::InsertOp;
use datafusion::logical_expr::{Expr, Operator, TableProviderFilterPushDown, TableType};
use datafusion::physical_plan::ExecutionPlan;
use datafusion::scalar::ScalarValue;
use std::collections::HashMap;
use std::sync::Arc;

/// PKS 表的 DataFusion 数据源。
///
/// - `storage`：来自 `PksDb::storage()` 的只读后端引用。
/// - `table`：表名。
/// - `entity`：表结构定义（决定 Arrow schema）。
/// - `visible_fields`：`entity.fields` 剔除 hidden 列后的子集（见 new）。
pub struct PksTableProvider {
    storage: Arc<dyn StorageBackend>,
    table: String,
    entity: Arc<EntityDef>,
    /// plan64 切片5：ANALYZE 统计注册表句柄（statistics() 列级填充源）。
    /// None = 旁路构造（foreign_provider 本地表等），列级维持 Absent。
    stats: Option<Arc<crate::engine::table_stats::TableStatsMap>>,
    /// plan64 切片3b：会话事务 overlay 通道（活跃 txn_id 读取器）。Some =
    /// scan 时问 executor 要本事务 pending 行合并（JOIN 读己写）；
    /// None = 旁路构造（无事务语义）。
    txn_overlay: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    /// overlay 行来源：executor 句柄（与 txn_overlay 成对注入）。
    overlay_executor: Option<Arc<pks_executor::DsqpExecutor>>,
    /// hidden 列（`FieldDef.hidden`，含归属列 `_pks_owner`）对 DataFusion 不可见：
    /// schema/投影/`SELECT *` 全部基于此列表。**DataFusion 的 projection 索引
    /// 针对 schema()（即 visible_fields），不能直接映射回 entity.fields**
    /// （索引会错位）。owner 过滤在 scan 内部以存储层 filter 形式注入，
    /// 不经过 Arrow schema（无法用 Expr 表达不存在的列）。
    visible_fields: Vec<FieldDef>,
}

// StorageBackend 未要求 Debug，故不能 #[derive(Debug)]；TableProvider 需要 Debug，手写一个。
impl std::fmt::Debug for PksTableProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PksTableProvider")
            .field("table", &self.table)
            .field("entity", &self.entity.table_name)
            .finish()
    }
}

impl PksTableProvider {
    /// 行身份列名（与 `pks_executor::uid::UID_FIELD` 同值；crate 间无依赖，
    /// 就地声明避免 datafusion→executor 循环依赖）。
    const UID_FIELD: &str = "_pks_uid";

    /// 无主键表的代理主键列名（db_ddl 注入，plan61 P0.2）。注入时未标 hidden
    /// （SELECT/WHERE 可定位行的意图），但 DataFusion 的 `INSERT ... VALUES`
    /// 行宽校验用同一 schema——可见会让每张无 PK 表的 INSERT 全部报
    /// "Inconsistent data length"（pg-regress v4 实测 480 处，2026-10-08）。
    /// 与 `_pks_uid` 同款纪律：INSERT 是基本盘，DF 面剔除；存储/DSQP 面
    /// 照常读写（insert_main 回填不受影响）。
    const SEQ_FIELD: &str = "_pks_seq";

    pub fn new(
        storage: Arc<dyn StorageBackend>,
        table: impl Into<String>,
        entity: Arc<EntityDef>,
    ) -> Self {
        Self::with_stats(storage, table, entity, None)
    }

    /// plan64 切片5：带统计注册表的构造（PksSessionContext 侧传入 db.table_stats）。
    pub fn with_stats(
        storage: Arc<dyn StorageBackend>,
        table: impl Into<String>,
        entity: Arc<EntityDef>,
        stats: Option<Arc<crate::engine::table_stats::TableStatsMap>>,
    ) -> Self {
        Self {
            // hidden 列之外再剔除 _pks_uid：它注入时未标 hidden（engine lib.rs
            // 建表注入，V3 列序绑定不能回溯改 schema），但它是行身份实现细节
            // 不属于用户 schema——SQL 语义下 SELECT * 不应暴露（slt_good 多表
            // JOIN 实测 12 列 vs 期望 9 列，hash 值数不符 324 vs 243）。
            // _pks_seq 同理剔除（见 SEQ_FIELD 注释：INSERT 行宽校验炸）。
            // GSI/后台回填走 storage 层不经此 provider，不受影响。
            visible_fields: entity
                .fields
                .iter()
                .filter(|f| {
                    !f.hidden && f.name != Self::UID_FIELD && f.name != Self::SEQ_FIELD
                })
                .cloned()
                .collect(),
            storage,
            table: table.into(),
            entity,
            stats,
            txn_overlay: None,
            overlay_executor: None,
        }
    }

    /// plan64 切片3b：接入事务 overlay 通道（活跃 txn_id 读取器 + executor
    /// 句柄）。PksSessionContext register_all 面调用；未接入 = 无事务语义。
    pub fn with_txn_overlay(
        mut self,
        overlay: Arc<dyn Fn() -> Option<String> + Send + Sync>,
        executor: Arc<pks_executor::DsqpExecutor>,
    ) -> Self {
        self.txn_overlay = Some(overlay);
        self.overlay_executor = Some(executor);
        self
    }
}
impl PksTableProvider {
    /// key_index 域是 i64——只有整型主键的等值才能直查。
    /// （Date/Timestamp 存储侧另有整形化编码，但编码不透明，保守排除。）
    fn is_integer_type(ft: &FieldType) -> bool {
        matches!(ft, FieldType::I64)
    }

    /// 主键等值点查（plan47 W1）：storage.get 走 PaxTable.key_index O(1) 直查
    /// （bitcask 热区先查、miss 落 pax 块内行定位），替代 scan_filtered 的
    /// Aeris 候选块 + 逐块 SIMD 线性路径。miss 返回空 batch（语义与
    /// scan_filtered 无行一致）。投影/limit 语义与原路径对齐（MemTable 包装）。
    async fn point_lookup_by_pk(
        &self,
        state: &dyn Session,
        target_fields: &[FieldDef],
        schema: &SchemaRef,
        mem_projection: Option<&Vec<usize>>,
        limit: Option<usize>,
        key: i64,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        let row = self
            .storage
            .get(&self.table, key)
            .map_err(|e| {
                DataFusionError::External(format!("PKS point get failed: {e}").into())
            })?;
        let rows: Vec<Row> = match row {
            Some(r) => vec![(*r).clone()],
            None => Vec::new(),
        };
        let batch = rows_to_record_batch(&rows, target_fields).map_err(|e| {
            DataFusionError::External(format!("Arrow conversion failed: {e}").into())
        })?;
        let mem_table = MemTable::try_new(schema.clone(), vec![vec![batch]])?;
        mem_table.scan(state, mem_projection, &[], limit).await
    }

    /// 清空整表（scan 全部主键 → 逐行 delete）。
    /// PKS storage 无原子 truncate，用此兜底（小表可接受；大表建议用 DROP+CREATE）。
    ///
    /// **B1 防线收敛点**：所有"全表清空"语义（TRUNCATE / 无 WHERE DELETE /
    /// INSERT OVERWRITE）都汇聚到此。受归属保护的表非超管调用 = 拒绝
    /// （正常路径已在各入口被 owner 过滤转为 scope 内删除，这里兜住漏网调用）。
    fn truncate_table(&self) -> Result<()> {
        if crate::auth::rls_mode() != crate::auth::RlsMode::Off
            && crate::auth::has_owner_field(&self.entity.fields)
            && !crate::auth::current_principal().is_some_and(|p| p.is_super_admin())
        {
            return Err(DataFusionError::Execution(format!(
                "table '{}': {}（全表清空需要管理员）",
                self.table,
                crate::auth::DENY_OR_MISSING
            )));
        }
        let rows = self
            .storage
            .scan(&self.table)
            .map_err(|e| DataFusionError::External(format!("PKS scan failed: {e}").into()))?;
        // 🟠-17c.1 修复：原先 `let _ = delete(...)` 静默忽略每行失败——truncate 不完整
        // 但返回 Ok(())。现累计失败数并 error log，让操作者发现部分删除失败。
        let mut failed: u64 = 0;
        for row in &rows {
            // Row.key 自带 i64 主键
            match self.storage.delete(&self.table, row.key) {
                Ok(()) => {}
                Err(e) => {
                    failed += 1;
                    tracing::warn!(
                        table = %self.table,
                        key = row.key,
                        error = %e,
                        "truncate_table: single-row delete failed, skipped"
                    );
                }
            }
        }
        if failed > 0 {
            tracing::error!(
                table = %self.table,
                total = rows.len(),
                failed,
                "truncate_table: {} row deletes failed, truncate incomplete",
                failed
            );
        }
        Ok(())
    }
}

// ===== DML 辅助函数（模块私有）=====

/// 执行一个 ExecutionPlan，收集所有 RecordBatch。
async fn collect_batches(
    plan: Arc<dyn ExecutionPlan>,
    state: &dyn Session,
) -> Result<Vec<RecordBatch>> {
    // DataFusion 54: collect(plan: Arc<dyn ExecutionPlan>, context: Arc<TaskContext>) -> Vec<RecordBatch>
    datafusion::physical_plan::collect(plan, state.task_ctx()).await
}

/// 构造一个返回单行 UInt64 "count" 的 ExecutionPlan（DML 返回契约）。
///
/// 用 MemTable 包装一个只含 count 单行的 batch，取它的 scan plan 作为返回值。
/// async 因为 MemTable::scan 是 async。
async fn count_plan(state: &dyn Session, count: u64) -> Result<Arc<dyn ExecutionPlan>> {
    use datafusion::arrow::datatypes::DataType;
    let schema = Arc::new(Schema::new(vec![Field::new(
        "count",
        DataType::UInt64,
        false,
    )]));
    let array = Arc::new(UInt64Array::from(vec![count]));
    let batch = RecordBatch::try_new(schema.clone(), vec![array])
        .map_err(|e| DataFusionError::External(format!("count batch construction failed: {e}").into()))?;
    let mem_table = MemTable::try_new(schema, vec![vec![batch]])
        .map_err(|e| DataFusionError::External(format!("MemTable construction failed: {e}").into()))?;
    // 复用 scan 的调用模式（与 pks_provider.rs:124 一致）：scan(state, projection, &[], limit)
    mem_table.scan(state, None, &[], None).await
}

/// 行级求值 DataFusion 下推 filter（OR/NOT 复合等不可下推形态）。
///
/// 🔴 SLT index/delete 实锤（2026-09-05）：`DELETE WHERE OR复合` 的 filters
/// 在 build_push_filters 全部被跳过 → push_filters 空 → 原实现走 truncate
/// 全删。此函数把原始 Expr 在行上精确求值，删除范围与 WHERE 语义一致。
/// 仅支持删扫所需的最小表达式集（列-字面量比较 + And/Or/Not 组合）；
/// 复杂形态（子查询/函数）求值失败时保守**放行该行**交由上层语义
/// （宁少删不误删——删错行不可逆）。

// ===== 模块拆分（2026-09-26，自原 2953 行单文件按层拆出）=====
// TableProvider trait impl（scan/DML 巨型方法体抽壳至 *_impl）
mod provider_trait;
// 表达式行内求值族（row_matches_expr/eval_expr_with_row/值转换）
mod expr_eval;
// 谓词下推：等值/范围提示两族
mod pushdown_filters;
mod pushdown_range;
// 巨型方法体（自由 async fn，self→provider）
mod scan_impl;
mod dml_impls;

pub(crate) use dml_impls::*;
pub(crate) use expr_eval::*;
pub(crate) use provider_trait::*;
pub(crate) use pushdown_filters::*;
pub(crate) use pushdown_range::*;
pub(crate) use scan_impl::*;
#[cfg(test)]
mod inlist_regress_tests;
#[cfg(test)]
mod provider_schema_tests;
#[cfg(test)]
mod provider_row_matches_tests;
#[cfg(test)]
mod provider_scalar_conv_tests;
#[cfg(test)]
mod provider_push_filter_tests;
#[cfg(test)]
mod provider_range_hints_tests;
#[cfg(test)]
mod provider_trait_dml_tests;
#[cfg(test)]
mod pk_ordering_tests;
#[cfg(all(test, feature = "sql-compat"))]
mod gin_prune_metrics_tests;
#[cfg(all(test, feature = "sql-compat"))]
mod prune_aliveness_probes;
