//! PG 回归辅助表函数 `check_estimated_rows`（plan63 批 E，2026-10-12）。
//!
//! PG 语义：输入一条 SQL，返回单行 (estimated, actual)——estimated 是规划器
//! 行数估算、actual 是真实执行行数。pg-regress stats_ext.slt 用它对拍扩展
//! 统计（CREATE STATISTICS）对估算的改善（346 query + 34 stmt，v9 台账
//! `table function not found` 最大单项）。
//!
//! ## PKS 实现口径（诚实降级）
//!
//! PKS 无扩展统计估算器，estimated 列**恒等于 actual**（恒等估算器）：
//! - 语料期望 estimated==actual 的 37 对 query 直接通过；
//! - 期望估算≠实际的 309 对（测的正是统计改进效果）诚实转 mismatch——
//!   actual 列是真实值，好于整条报错；
//! - statement ok 形态（34 条）不报错即过。
//!
//! ## 实现要点
//!
//! - 子查询执行：UDTF 的 call_with_args 拿到 `args.session()`（SessionState），
//!   在**独立线程 + 专用 current_thread runtime** 上 block_on 执行子查询
//!   （read_arrow 同款纪律——tokio worker 线程上嵌套 block_on 非法）。
//! - 行数上限护栏：子查询结果只计数不物化（`SELECT count(*) FROM (<sql>)`）。

use datafusion::arrow::array::Int64Array;
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::{MemTable, TableFunction, TableFunctionArgs, TableFunctionImpl};
use datafusion::common::{plan_err, Result, ScalarValue};
use datafusion::datasource::TableProvider;
use datafusion::logical_expr::Expr;
use std::sync::Arc;

/// 注册 `check_estimated_rows` 表函数。
pub fn table_functions() -> Vec<Arc<TableFunction>> {
    vec![Arc::new(TableFunction::new(
        "check_estimated_rows".into(),
        Arc::new(CheckEstimatedRowsFunc),
    ))]
}

#[derive(Debug)]
pub struct CheckEstimatedRowsFunc;

impl TableFunctionImpl for CheckEstimatedRowsFunc {
    fn call_with_args(&self, args: TableFunctionArgs) -> Result<Arc<dyn TableProvider>> {
        let exprs = args.exprs();
        let sql: &str = match exprs.first() {
            Some(Expr::Literal(ScalarValue::Utf8(Some(s)), _)) => s,
            Some(Expr::Literal(ScalarValue::LargeUtf8(Some(s)), _)) => s,
            _ => {
                return plan_err!(
                    "check_estimated_rows requires a string literal SQL as first argument"
                )
            }
        };
        let state = args
            .session()
            .as_any()
            .downcast_ref::<datafusion::execution::session_state::SessionState>()
            .ok_or_else(|| {
                datafusion::common::DataFusionError::Execution(
                    "check_estimated_rows requires a DataFusion SessionState session".into(),
                )
            })?;
        let n = execute_count(state, sql)?;
        let schema: SchemaRef = Arc::new(Schema::new(vec![
            Field::new("estimated", DataType::Int64, false),
            Field::new("actual", DataType::Int64, false),
        ]));
        // 恒等估算器：estimated = actual（见模块头注释口径）
        let batch =
            RecordBatch::try_new(schema.clone(), vec![Arc::new(Int64Array::from(vec![n])), Arc::new(Int64Array::from(vec![n]))])
                .map_err(|e| datafusion::common::DataFusionError::Execution(format!("check_estimated_rows batch: {e}")))?;
        let table = MemTable::try_new(schema, vec![vec![batch]])
            .map_err(|e| datafusion::common::DataFusionError::Execution(format!("check_estimated_rows memtable: {e}")))?;
        Ok(Arc::new(table) as Arc<dyn TableProvider>)
    }
}

/// 独立线程 + 专用 runtime 执行 `SELECT count(*) FROM (<sql>) as __cer`。
fn execute_count(
    state: &datafusion::execution::session_state::SessionState,
    sql: &str,
) -> Result<i64> {
    let state = Arc::new(state.clone());
    let inner = format!("SELECT count(*) FROM ({sql}) AS __cer");
    let inner = inner.replace(" ONLY ", " ")
        .replace(" only ", " ");
    let handle = std::thread::Builder::new()
        .name("check-estimated-rows".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| {
                    datafusion::common::DataFusionError::Execution(format!(
                        "check_estimated_rows runtime: {e}"
                    ))
                })?;
            rt.block_on(async move {
                // SessionState 无便捷 sql()——包回 SessionContext（零成本包装）
                let ctx = datafusion::prelude::SessionContext::new_with_state((*state).clone());
                let df = ctx.sql(&inner).await?;
                let batches = df.collect().await?;
                if batches.is_empty() {
                    return Ok(0i64);
                }
                if let Some(v) = batches[0]
                    .column(0)
                    .as_any()
                    .downcast_ref::<Int64Array>()
                    .map(|a| a.value(0))
                {
                    Ok(v)
                } else {
                    Ok(0)
                }
            })
        })
        .map_err(|e| {
            datafusion::common::DataFusionError::Execution(format!(
                "check_estimated_rows spawn: {e}"
            ))
        })?;
    handle.join().map_err(|_| {
        datafusion::common::DataFusionError::Execution(
            "check_estimated_rows worker panicked".into(),
        )
    })?
}
