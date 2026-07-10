//! `PksTableProvider` — 把 PKS 存储适配成 DataFusion 数据源。
//!
//! 实现 [`TableProvider`]，**只读**消费 `StorageBackend`（通过 `PksDb::storage()` 访问器），
//! 不修改任何存储/执行核心。schema 取自 `EntityDef`；scan 全量行后交给 DataFusion 做投影/过滤/聚合。

use crate::datafusion::arrow_conv::{entity_to_arrow_schema, rows_to_record_batch};
use crate::entity::EntityDef;
use crate::storage::pks_backend::StorageBackend;
use async_trait::async_trait;
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::{DataFusionError, Result, Statistics};
use datafusion::datasource::MemTable;
use datafusion::logical_expr::{Expr, TableType};
use datafusion::physical_plan::ExecutionPlan;
use std::any::Any;
use std::sync::Arc;

/// PKS 表的 DataFusion 数据源。
///
/// - `storage`：来自 `PksDb::storage()` 的只读后端引用。
/// - `table`：表名。
/// - `entity`：表结构定义（决定 Arrow schema）。
pub struct PksTableProvider {
    storage: Arc<dyn StorageBackend>,
    table: String,
    entity: Arc<EntityDef>,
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
    pub fn new(storage: Arc<dyn StorageBackend>, table: impl Into<String>, entity: Arc<EntityDef>) -> Self {
        Self {
            storage,
            table: table.into(),
            entity,
        }
    }
}

#[async_trait]
impl TableProvider for PksTableProvider {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn schema(&self) -> SchemaRef {
        entity_to_arrow_schema(&self.entity)
    }

    fn table_type(&self) -> TableType {
        TableType::Base
    }

    async fn scan(
        &self,
        state: &dyn Session,
        projection: Option<&Vec<usize>>,
        filters: &[Expr],
        limit: Option<usize>,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        // Phase 1：全量扫描 PKS 存储为单个 RecordBatch，复用 DataFusion 自带 MemTable
        // 生成执行计划（投影/limit 由 MemTable/DataFusion 优化器处理）。
        // filter 下推留待后续 Phase（可改走 scan_filtered 做存储层剪枝）。
        let rows = self
            .storage
            .scan(&self.table)
            .map_err(|e| DataFusionError::External(format!("PKS scan failed: {e}").into()))?;
        let batch = rows_to_record_batch(&rows, &self.entity)
            .map_err(|e| DataFusionError::External(format!("Arrow conversion failed: {e}").into()))?;
        let mem_table = MemTable::try_new(self.schema(), vec![vec![batch]])?;
        mem_table.scan(state, projection, filters, limit).await
    }

    /// Phase 4：向 DataFusion 提供精确行数（`storage.count`），让 CBO 优化器选择更好的计划
    /// （如 broadcast vs hash join）。列级统计留空（Absent）。
    fn statistics(&self) -> Option<Statistics> {
        use datafusion::common::stats::Precision;
        let num_rows = self
            .storage
            .count(&self.table)
            .map(|n| Precision::Exact(n as usize))
            .unwrap_or(Precision::Absent);
        let mut stats = Statistics::new_unknown(self.schema().as_ref());
        stats.num_rows = num_rows;
        Some(stats)
    }
}
