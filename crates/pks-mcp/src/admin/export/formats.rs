//! 导出格式器（自 export.rs 1:1 下沉）：csv/json/xlsx/parquet + 压缩选择。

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

pub(crate) fn export_batches(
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
pub(crate) fn file_ext(format: &str) -> &'static str {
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
pub(crate) fn audit_export(server: &McpServer, table: &str, format: &str, result: &str, rows: u64) {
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
