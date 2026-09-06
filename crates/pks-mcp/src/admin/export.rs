//! 数据导出 API — Dashboard 数据导出端点
//!
//! 端点：
//!  - GET /api/export/table?table=xxx&format=csv|xlsx|parquet|json&limit=N
//!  - POST /api/export/query  { "sql": "...", "format": "csv" }
//!
//! 依赖 feature `datafusion-integration`。

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::header::HeaderValue;
use hyper::{Request, Response, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::datafusion::quote_ident;
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;
use sqlparser::ast::Statement;

use super::{err, ok};

type BoxRes = Result<Response<Full<Bytes>>, hyper::Error>;

/// 读取请求 body 并解析 JSON。
async fn parse_body<B>(req: Request<B>) -> Result<Value, Response<Full<Bytes>>>
where
    B: BodyExt + Send + Unpin,
{
    let collected = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return Err(json_response(
                StatusCode::BAD_REQUEST,
                &err("Body read error"),
            ));
        }
    };
    match serde_json::from_slice::<Value>(&collected) {
        Ok(v) => Ok(v),
        Err(e) => Err(json_response(
            StatusCode::BAD_REQUEST,
            &err(&format!("Invalid JSON: {e}")),
        )),
    }
}

/// 解析查询参数（简单实现，避免引入 url crate）。
fn parse_query_params(query: &str) -> std::collections::HashMap<String, String> {
    let mut params = std::collections::HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let mut kv = pair.splitn(2, '=');
        let key = kv.next().unwrap_or_default().trim().to_string();
        let val = kv.next().unwrap_or_default().trim().to_string();
        if !key.is_empty() {
            params.insert(key, val);
        }
    }
    params
}

/// GET /api/export/table?table=xxx&format=csv&limit=100000
///
/// 导出表数据为 CSV/Excel/Parquet/JSON 格式。
#[cfg(feature = "datafusion-integration")]
pub async fn handle_export_table<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let query = req.uri().query().unwrap_or_default();
    let params = parse_query_params(query);

    let table = params.get("table").map(|v| v.as_str()).unwrap_or_default();
    let format = params.get("format").map(|v| v.as_str()).unwrap_or("csv");
    // §十 parquet 压缩 codec（默认 zstd）；对非 parquet 格式无影响。
    let compression = params
        .get("compression")
        .map(|v| v.as_str())
        .unwrap_or("zstd");
    // 安全修复：limit 未封顶，调用方可传任意 usize 强制 DataFusion 物化巨大结果集。
    // 此端点不走 validate_request，故在此本地封顶。与 ABSOLUTE_MAX_LIMIT 对齐。
    const MAX_EXPORT_LIMIT: usize = 1_000_000;
    let limit: usize = params
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(100_000)
        .min(MAX_EXPORT_LIMIT);

    if table.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("table is required"),
        ));
    }

    // 用 DataFusion 查询表数据
    let ctx = crate::datafusion::PksSessionContext::new(&server.db);
    let sql = format!("SELECT * FROM {} LIMIT {}", quote_ident(table), limit);
    let batches = match ctx.sql(&sql).await {
        Ok(b) => b,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("query failed: {e}")),
            ));
        }
    };

    let bytes = export_batches(&batches, format, table, compression);
    match bytes {
        Ok((content_type, body)) => {
            // 审计：导出成功
            let total_rows: usize = batches.iter().map(|b| b.num_rows()).sum();
            audit_export(server, table, format, "success", total_rows as u64);
            // 🟡-2 修复（03-mcp）：table 来自用户输入，直接拼入 Content-Disposition
            // 可注入 \r\n 导致 header 注入。先 sanitize 再用 HeaderValue::from_str 兜底校验。
            let safe_table: String = table
                .chars()
                .filter(|c| !c.is_control() && *c != '"' && *c != '\\')
                .collect();
            let cd_value = HeaderValue::from_str(&format!(
                "attachment; filename=\"{}.{}\"",
                safe_table,
                file_ext(format)
            ))
            .unwrap_or_else(|_| HeaderValue::from_static("attachment; filename=\"export.bin\""));
            Ok(Response::builder()
                .status(StatusCode::OK)
                .header("Content-Type", content_type)
                .header("Content-Disposition", cd_value)
                .body(Full::new(body))
                .expect("标准状态码 + Full body 静态不可失败"))
        }
        Err(e) => {
            audit_export(server, table, format, "error", 0);
            Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("export failed: {e}")),
            ))
        }
    }
}

/// POST /api/export/query
///
/// 请求体：
/// ```json
/// { "sql": "SELECT * FROM users WHERE age > 18", "format": "csv" }
/// ```
#[cfg(feature = "datafusion-integration")]
pub async fn handle_export_query<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let sql = body.get("sql").and_then(|v| v.as_str()).unwrap_or_default();
    let format = body.get("format").and_then(|v| v.as_str()).unwrap_or("csv");
    // §十 parquet 压缩 codec（默认 zstd）；对非 parquet 格式无影响。
    let compression = body
        .get("compression")
        .and_then(|v| v.as_str())
        .unwrap_or("zstd");

    if sql.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("sql is required"),
        ));
    }

    let stmts = crate::sql_compat::parser::parse_sql(sql);
    let stmts = match stmts {
        Ok(s) => s,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("SQL parse error: {e}")),
            ));
        }
    };
    for stmt in &stmts {
        if !matches!(stmt, Statement::Query(_)) {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("仅允许 SELECT 查询，禁止写操作"),
            ));
        }
    }

    let ctx = crate::datafusion::PksSessionContext::new(&server.db);
    let batches = match ctx.sql(sql).await {
        Ok(b) => b,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("query failed: {e}")),
            ));
        }
    };

    let bytes = export_batches(&batches, format, "query_result", compression);
    match bytes {
        Ok((content_type, body)) => {
            // 审计：查询导出成功
            let total_rows: usize = batches.iter().map(|b| b.num_rows()).sum();
            audit_export(server, "query_result", format, "success", total_rows as u64);
            let cd_value = HeaderValue::from_str(&format!(
                "attachment; filename=\"query_result.{}\"",
                file_ext(format)
            ))
            .unwrap_or_else(|_| {
                HeaderValue::from_static("attachment; filename=\"query_result.bin\"")
            });
            Ok(Response::builder()
                .status(StatusCode::OK)
                .header("Content-Type", content_type)
                .header("Content-Disposition", cd_value)
                .body(Full::new(body))
                .expect("标准状态码 + Full body 静态不可失败"))
        }
        Err(e) => {
            audit_export(server, "query_result", format, "error", 0);
            Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("export failed: {e}")),
            ))
        }
    }
}

/// 把 RecordBatch 列表导出为指定格式的字节。
fn export_batches(
    batches: &[datafusion::arrow::record_batch::RecordBatch],
    format: &str,
    table_name: &str,
    compression: &str,
) -> Result<(String, Bytes), String> {
    match format.to_lowercase().as_str() {
        "csv" => export_csv(batches).map(|b| ("text/csv".into(), b)),
        "json" | "ndjson" => export_json(batches).map(|b| ("application/json".into(), b)),
        #[cfg(feature = "excel-export")]
        "xlsx" => export_xlsx(batches, table_name).map(|b| {
            (
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".into(),
                b,
            )
        }),
        #[cfg(not(feature = "excel-export"))]
        "xlsx" => Err(
            "Excel export not supported in this build (feature 'excel-export' disabled)".into(),
        ),
        "parquet" => {
            export_parquet(batches, compression).map(|b| ("application/octet-stream".into(), b))
        }
        _ => Err(format!(
            "unsupported export format: {} (supported: csv/json/xlsx/parquet)",
            format
        )),
    }
}

/// 导出为 CSV。
fn export_csv(batches: &[datafusion::arrow::record_batch::RecordBatch]) -> Result<Bytes, String> {
    use datafusion::arrow::csv::writer::Writer;
    let mut buf = Vec::new();
    {
        let mut writer = Writer::new(&mut buf);
        for batch in batches {
            writer
                .write(batch)
                .map_err(|e| format!("CSV write failed: {e}"))?;
        }
    }
    Ok(Bytes::from(buf))
}

/// 导出为 JSON（每行一个 JSON 对象，ndjson 格式）。
fn export_json(batches: &[datafusion::arrow::record_batch::RecordBatch]) -> Result<Bytes, String> {
    let rows = crate::datafusion::arrow_conv::record_batches_to_rows(batches);
    let mut buf = Vec::new();
    for row in rows {
        let line =
            serde_json::to_string(&row).map_err(|e| format!("JSON serialization failed: {e}"))?;
        buf.extend_from_slice(line.as_bytes());
        buf.push(b'\n');
    }
    Ok(Bytes::from(buf))
}

/// 导出为 Excel（.xlsx）。
#[cfg(feature = "excel-export")]
fn export_xlsx(
    batches: &[datafusion::arrow::record_batch::RecordBatch],
    table_name: &str,
) -> Result<Bytes, String> {
    use rust_xlsxwriter::{Format, Workbook};

    let mut workbook = Workbook::new();
    let worksheet = workbook
        .add_worksheet()
        .set_name(sanitize_sheet_name(table_name))
        .map_err(|e| format!("Excel worksheet creation failed: {e}"))?;

    // 写入表头
    if batches.is_empty() {
        return Ok(Bytes::from(
            workbook
                .save_to_buffer()
                .map_err(|e| format!("Excel write-out failed: {e}"))?,
        ));
    }

    let schema = batches[0].schema();
    let header_format = Format::new().set_bold();
    for (col_idx, field) in schema.fields().iter().enumerate() {
        worksheet
            .write_with_format(0, col_idx as u16, field.name(), &header_format)
            .map_err(|e| format!("Excel header write failed: {e}"))?;
    }

    // 写入数据行
    use datafusion::arrow::array::Array;
    let mut row_idx = 1u32;
    for batch in batches {
        let ncols = batch.num_columns();
        let nrows = batch.num_rows();
        for r in 0..nrows {
            for c in 0..ncols {
                let array = batch.column(c);
                if array.is_null(r) {
                    continue;
                }
                let val = arrow_value_to_string(array.as_ref(), r);
                let _ = worksheet.write(row_idx, c as u16, val);
            }
            row_idx += 1;
        }
    }

    let buf = workbook
        .save_to_buffer()
        .map_err(|e| format!("Excel write-out failed: {e}"))?;
    Ok(Bytes::from(buf))
}

/// 导出为 Parquet（真 parquet 格式）。
///
/// 使用 `parquet` crate 的 `ArrowWriter`，生成可被任何标准 Parquet reader
/// （duckdb / spark / pandas / pyarrow）读取的文件。
///
/// `compression` 控制 parquet 列存压缩 codec（§十 enable_compression 透传）：
/// "none" / "snappy" / "zstd" / "gzip"，默认 "zstd"（兼顾压缩比与速度）。
fn export_parquet(
    batches: &[datafusion::arrow::record_batch::RecordBatch],
    compression: &str,
) -> Result<Bytes, String> {
    use parquet::arrow::ArrowWriter;

    let mut buf = Vec::new();
    let schema = if batches.is_empty() {
        std::sync::Arc::new(datafusion::arrow::datatypes::Schema::empty())
    } else {
        batches[0].schema()
    };

    // §十 根据 compression 参数构建 WriterProperties（默认 ZSTD level 3）。
    let codec = parquet_compression(compression);
    let props = parquet::file::properties::WriterProperties::builder()
        .set_compression(codec)
        .build();

    // ArrowWriter 需要 Write；Vec<u8> 满足。
    let mut writer = ArrowWriter::try_new(&mut buf, schema, Some(props))
        .map_err(|e| format!("Parquet writer construction failed: {e}"))?;
    for batch in batches {
        writer
            .write(batch)
            .map_err(|e| format!("Parquet write failed: {e}"))?;
    }
    writer
        .close()
        .map_err(|e| format!("Parquet close failed: {e}"))?;
    Ok(Bytes::from(buf))
}

/// §十 将压缩参数字符串映射为 parquet `Compression` codec。
///
/// 支持：`none`（不压缩）、`snappy`（最快）、`zstd`（默认，最佳综合比，level 3）、
/// `gzip`（最大兼容，level 6）。未知值回退到 `zstd`。
fn parquet_compression(s: &str) -> parquet::basic::Compression {
    use parquet::basic::{Compression, GzipLevel, ZstdLevel};
    match s.to_lowercase().as_str() {
        "none" | "uncompressed" => Compression::UNCOMPRESSED,
        "snappy" => Compression::SNAPPY,
        "gzip" => Compression::GZIP(GzipLevel::try_new(6).expect("gzip level 6 在合法范围")),
        // 默认：ZSTD level 3（zstd 推荐的平衡点）
        _ => Compression::ZSTD(ZstdLevel::try_new(3).expect("zstd level 3 在合法范围")),
    }
}

/// 把 Arrow 数组的第 i 个元素转为字符串。
fn arrow_value_to_string(array: &dyn datafusion::arrow::array::Array, i: usize) -> String {
    use datafusion::arrow::array::*;
    use datafusion::arrow::datatypes::DataType;
    match array.data_type() {
        DataType::Boolean => array
            .as_any()
            .downcast_ref::<BooleanArray>()
            .map(|a| a.value(i).to_string())
            .unwrap_or_default(),
        DataType::Int64 => array
            .as_any()
            .downcast_ref::<Int64Array>()
            .map(|a| a.value(i).to_string())
            .unwrap_or_default(),
        DataType::Int32 => array
            .as_any()
            .downcast_ref::<Int32Array>()
            .map(|a| a.value(i).to_string())
            .unwrap_or_default(),
        DataType::Float64 => array
            .as_any()
            .downcast_ref::<Float64Array>()
            .map(|a| a.value(i).to_string())
            .unwrap_or_default(),
        DataType::Float32 => array
            .as_any()
            .downcast_ref::<Float32Array>()
            .map(|a| a.value(i).to_string())
            .unwrap_or_default(),
        DataType::Utf8 => array
            .as_any()
            .downcast_ref::<StringArray>()
            .map(|a| a.value(i).to_string())
            .unwrap_or_default(),
        _ => format!("{:?}", array),
    }
}

/// 工作表名不能含特殊字符，且 ≤ 31 字符。
#[cfg(feature = "excel-export")]
fn sanitize_sheet_name(name: &str) -> String {
    let sanitized: String = name
        .chars()
        .filter(|c| !matches!(c, '[' | ']' | '*' | '?' | '\\' | '/' | ':'))
        .collect();
    let truncated = sanitized.chars().take(31).collect::<String>();
    if truncated.is_empty() {
        "Sheet1".to_string()
    } else {
        truncated
    }
}

/// 格式对应的文件扩展名。
fn file_ext(format: &str) -> &'static str {
    match format.to_lowercase().as_str() {
        "csv" => "csv",
        "json" | "ndjson" => "json",
        "xlsx" => "xlsx",
        "parquet" => "parquet",
        _ => "bin",
    }
}

// ===== 审计辅助函数（Plan3 九）=====

/// 记录导出操作的审计日志（post-commit，容错模式）。
fn audit_export(server: &McpServer, table: &str, format: &str, result: &str, rows: u64) {
    use crate::protocol::audit_log::AuditInput;
    let mut filters = std::collections::HashMap::new();
    filters.insert("format".into(), json!(format));

    let _ = server.db.executor.audit_manager.audit(
        "migration-system",
        AuditInput {
            operation: "export",
            table,
            filters: &filters,
            result,
            rows_affected: rows,
            trace_id: None,
            ip: None,
            extend: None,
            new_value: None,
            old_value: None,
        },
    );
}
