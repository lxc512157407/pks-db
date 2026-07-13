//! `PksTableProvider` — 把 PKS 存储适配成 DataFusion 数据源。
//!
//! 实现 [`TableProvider`]，**只读**消费 `StorageBackend`（通过 `PksDb::storage()` 访问器），
//! 不修改任何存储/执行核心。schema 取自 `EntityDef`；scan 全量行后交给 DataFusion 做投影/过滤/聚合。

use crate::datafusion::arrow_conv::{
    entity_to_arrow_schema, fields_to_schema, rows_to_record_batch,
};
use crate::entity::{EntityDef, FieldDef};
use crate::storage::pks_backend::StorageBackend;
use async_trait::async_trait;
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::{DataFusionError, Result, Statistics};
use datafusion::datasource::MemTable;
use datafusion::logical_expr::{Expr, Operator, TableProviderFilterPushDown, TableType};
use datafusion::physical_plan::ExecutionPlan;
use datafusion::scalar::ScalarValue;
use std::any::Any;
use std::collections::HashMap;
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
    pub fn new(
        storage: Arc<dyn StorageBackend>,
        table: impl Into<String>,
        entity: Arc<EntityDef>,
    ) -> Self {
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
        // 投影子集（仅 Some 非空才下推；None/Some([]) 交 MemTable）。
        let projected: Option<Vec<FieldDef>> = projection.and_then(|idx| {
            if idx.is_empty() {
                return None;
            }
            let f: Vec<FieldDef> = idx
                .iter()
                .filter_map(|&i| self.entity.fields.get(i).cloned())
                .collect();
            // 所有索引必须命中，否则放弃下推、回退保安全
            if f.len() == idx.len() { Some(f) } else { None }
        });

        // filter 下推（#1）：col-op-literal 谓词 → DSQP 过滤格式，存储层剪枝减行。
        let push_filters = build_push_filters(filters);

        // 读数据：filter 下推优先（减行）→ 投影下推（减列）→ 全扫
        let rows = if !push_filters.is_empty() {
            self.storage
                .scan_filtered(&self.table, &push_filters)
                .map_err(|e| {
                    DataFusionError::External(format!("PKS scan_filtered failed: {e}").into())
                })?
        } else if let Some(fields) = &projected {
            let names: Vec<String> = fields.iter().map(|f| f.name.clone()).collect();
            self.storage
                .scan_projected(&self.table, &names)
                .map_err(|e| {
                    DataFusionError::External(format!("PKS scan_projected failed: {e}").into())
                })?
        } else {
            self.storage
                .scan(&self.table)
                .map_err(|e| DataFusionError::External(format!("PKS scan failed: {e}").into()))?
        };

        // 目标列：投影子集（rows_to_record_batch 用 index_map 从 rows 里挑，无视 rows 实际列集）。
        let (target_fields, schema, mem_projection) = match &projected {
            Some(fields) => (fields.as_slice(), fields_to_schema(fields), None),
            None => (self.entity.fields.as_slice(), self.schema(), projection),
        };
        let batch = rows_to_record_batch(&rows, target_fields).map_err(|e| {
            DataFusionError::External(format!("Arrow conversion failed: {e}").into())
        })?;
        // filter 已在 scan_filtered 应用（Exact，DataFusion 不再过滤）→ MemTable 不传 filter。
        let mem_table = MemTable::try_new(schema, vec![vec![batch]])?;
        mem_table.scan(state, mem_projection, &[], limit).await
    }

    /// 声明哪些 filter 可在 scan 期间由本 provider 应用。
    ///
    /// `列 op 字面量`（=,!=,<,<=,>,>=）返回 Exact —— 但**仅当该列在所有可下推 filter 中只出现一次**。
    /// 因为 DSQP 过滤格式 `{col: {"$op": v}}` 一列只能表达一个算子；同列多算子（如 BETWEEN 展开成
    /// `age>=26 AND age<=35`、或 NOT IN 展开成多个 `<>`）合并后存储层只读首个算子 → 丢条件 → 错误。
    /// 故同列多 filter 一律 Unsupported，交 DataFusion 兜底（正确）。其它形式（字面量在左、列 op 列、函数）同样 Unsupported。
    fn supports_filters_pushdown(
        &self,
        filters: &[&Expr],
    ) -> Result<Vec<TableProviderFilterPushDown>> {
        let parsed: Vec<Option<String>> = filters
            .iter()
            .map(|f| try_push_filter(f).map(|(c, _, _)| c))
            .collect();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for c in parsed.iter().flatten() {
            *counts.entry(c.as_str()).or_default() += 1;
        }
        Ok(parsed
            .iter()
            .map(|c| {
                let pushable = c
                    .as_ref()
                    .is_some_and(|col| counts.get(col.as_str()) == Some(&1));
                if pushable {
                    TableProviderFilterPushDown::Exact
                } else {
                    TableProviderFilterPushDown::Unsupported
                }
            })
            .collect())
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

/// 把可下推的 filter（等值 + 范围）收集为 DSQP 过滤格式。
///
/// - 等值用**裸值** `{col: val}`（两后端都接受裸值等值；PaxBackend 不识别 `{$eq}`）。
/// - 范围用对象形式 `{col: {"$gte": n}}`（两后端经 `protocol::parse_filter` 都识别 $gt/$gte/$lt/$lte/$ne）。
///   PaxBackend 范围逐行过滤已修复（此前整块返回），故范围下推现可安全启用。
///
/// **同列多 filter 一律跳过**（与 `supports_filters_pushdown` 一致）：DSQP 格式一列只能一个算子，
/// 合并会丢条件（BETWEEN→`$gte`+`$lte`、NOT IN→多个 `$ne`）。同列多 filter 交 DataFusion 兜底。
fn build_push_filters(filters: &[Expr]) -> HashMap<String, serde_json::Value> {
    let parsed: Vec<Option<(String, String, serde_json::Value)>> =
        filters.iter().map(try_push_filter).collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for p in &parsed {
        if let Some((c, _, _)) = p {
            *counts.entry(c.clone()).or_default() += 1;
        }
    }
    let mut map = HashMap::new();
    for (col, op, val) in parsed.into_iter().flatten() {
        if counts.get(&col) != Some(&1) {
            continue; // 同列多 op：存储无法表达，跳过（DataFusion 兜底）
        }
        if op == "$eq" {
            map.insert(col, val); // 裸值等值
        } else {
            map.insert(col, serde_json::json!({ op: val }));
        }
    }
    map
}

/// 尝试把单个 DataFusion `Expr` 比较谓词翻成 `(列名, "$op", 值)`。
/// 支持 `列 op 字面量`（=,!=,<,<=,>,>=）；字面量在左 / 列 op 列 / 其它返回 None（DataFusion 兜底）。
fn try_push_filter(expr: &Expr) -> Option<(String, String, serde_json::Value)> {
    let Expr::BinaryExpr(be) = expr else {
        return None;
    };
    let op_str = match be.op {
        Operator::Eq => "$eq",
        Operator::NotEq => "$ne",
        Operator::Lt => "$lt",
        Operator::LtEq => "$lte",
        Operator::Gt => "$gt",
        Operator::GtEq => "$gte",
        _ => return None,
    };
    let (col, scalar) = match (be.left.as_ref(), be.right.as_ref()) {
        (Expr::Column(c), Expr::Literal(s)) => (c.name.clone(), s),
        _ => return None, // 字面量在左 / 非列-字面量 → 不下推
    };
    let value = scalar_to_json(scalar)?;
    Some((col, op_str.to_string(), value))
}

/// `ScalarValue` → JSON（仅常见标量类型且非 NULL；NULL/其它 → None 不下推）。
fn scalar_to_json(sv: &ScalarValue) -> Option<serde_json::Value> {
    match sv {
        ScalarValue::Int64(Some(v)) => Some(serde_json::json!(v)),
        ScalarValue::Int32(Some(v)) => Some(serde_json::json!(v)),
        ScalarValue::Float64(Some(v)) => Some(serde_json::json!(v)),
        ScalarValue::Utf8(Some(v)) | ScalarValue::LargeUtf8(Some(v)) => Some(serde_json::json!(v)),
        ScalarValue::Boolean(Some(v)) => Some(serde_json::json!(v)),
        _ => None,
    }
}
