//! SHOW 命令网关（plan62 F-03③）：psql/JDBC 探查命令直出。
//!
//! SHOW TABLES/VIEWS/SCHEMAS/DATABASES/<variable> 此前落 classify Unsupported
//! 整批被拒——psql `\dt` 系探查与 JDBC 连接元数据探测全部报错。本网关把 SHOW
//! 映射到 pg_catalog 快照面直出（与目录查询同口径），在 try_catalog_gateway
//! 的 classify 之前拦截。注意 handler 与 PksDialect 解析面解耦：本函数只做
//! 文本前缀分发（parse 在 classify/Parse 阶段另行校验），方言差异在此容忍。

use std::sync::Arc;

use datafusion::arrow::array::{Array, StringArray};
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::arrow::record_batch::RecordBatch;

use super::*;
use crate::pg_catalog::PgCatalogSnapshot;

/// 构造单列文本结果集（SHOW 各形态的公共出口）。
fn show_query_response(
    col_name: &str,
    values: Vec<String>,
    max_rows: usize,
) -> PgWireResult<Vec<Response>> {
    let schema = Arc::new(Schema::new(vec![Field::new(
        col_name,
        DataType::Utf8,
        false,
    )]));
    let batch = RecordBatch::try_new(schema.clone(), vec![Arc::new(StringArray::from(values))])
        .map_err(|e| user_error(SQLSTATE_INTERNAL, format!("SHOW result build failed: {e}")))?;
    let fields = schema_to_field_infos(&schema);
    let rows = record_batches_to_data_rows(std::slice::from_ref(&batch), &schema, max_rows)?;
    Ok(vec![Response::Query(QueryResponse::new(
        fields,
        stream::iter(rows.into_iter().map(Ok)),
    ))])
}

/// SHOW 命令分发（文本前缀判定，执行走 pg_catalog 快照）。
pub(crate) fn handle_show_command(
    db: &Arc<PksDb>,
    sql: &str,
    max_rows: usize,
) -> Option<PgWireResult<Vec<Response>>> {
    let lower = sql.trim().trim_end_matches(';').to_ascii_lowercase();
    let rest = lower.trim_start_matches("show").trim();

    // SHOW TABLES → 用户表清单（information_schema.tables 口径：__ 前缀内部表
    // 不进目录，与 pg_class 同一过滤纪律）
    if rest == "tables" {
        let snapshot = PgCatalogSnapshot::build(&db.entity_graph());
        let mut names: Vec<String> = Vec::new();
        if let Some(batch) = snapshot.tables.get("pg_catalog.pg_class") {
            let col = batch.column_by_name("relname");
            if let Some(arr) = col.and_then(|c| c.as_any().downcast_ref::<StringArray>()) {
                for i in 0..arr.len() {
                    names.push(arr.value(i).to_string());
                }
            }
        }
        return Some(show_query_response("Tables_in_database", names, max_rows));
    }

    // SHOW VIEWS → 空集（v1 目录无视图快照；空表非错误，客户端可继续）
    if rest == "views" || rest == "materialized views" {
        return Some(show_query_response("Views_in_database", vec![], max_rows));
    }

    // SHOW SCHEMAS / SHOW DATABASES / SHOW CATALOGS → namespace 清单
    if rest == "schemas" || rest == "databases" || rest == "catalogs" {
        let snapshot = PgCatalogSnapshot::build(&db.entity_graph());
        let mut names: Vec<String> = Vec::new();
        if let Some(batch) = snapshot.tables.get("pg_catalog.pg_namespace") {
            if let Some(arr) = batch
                .column_by_name("nspname")
                .and_then(|c| c.as_any().downcast_ref::<StringArray>())
            {
                for i in 0..arr.len() {
                    names.push(arr.value(i).to_string());
                }
            }
        }
        return Some(show_query_response("Schema", names, max_rows));
    }

    // SHOW <variable> → 单行单列。值面未建模：PG 对未知 variable 报错
    // （unrecognized configuration parameter），这里宽放回 variable 名，
    // 避免 JDBC/psql 连接参数探测炸连接（v1.2 SET 面同款兼容口径）。
    let var = rest.split_whitespace().next().unwrap_or("");
    if !var.is_empty() {
        return Some(show_query_response(
            &format!("{var}"),
            vec![var.to_string()],
            max_rows,
        ));
    }

    None
}
