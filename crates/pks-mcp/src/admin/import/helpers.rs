use crate::mcp::server::McpServer;
use datafusion::arrow::array::Array;
use serde_json::{Value, json};
use std::collections::HashMap;

/// 把 RecordBatch 列表转为 JSON 行数组（最多 N 行，用于前端预览）。
pub(super) fn batches_to_json_rows(
    batches: &[datafusion::arrow::record_batch::RecordBatch],
) -> Vec<Value> {
    use datafusion::arrow::array::Array;

    let mut rows = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        let ncols = batch.num_columns();
        let nrows = batch.num_rows();
        for row_idx in 0..nrows {
            if rows.len() >= 100 {
                return rows;
            }
            let mut row_obj = serde_json::Map::new();
            for col_idx in 0..ncols {
                let field = schema.field(col_idx);
                let col_name = field.name();
                let array = batch.column(col_idx);
                if array.is_null(row_idx) {
                    row_obj.insert(col_name.clone(), Value::Null);
                } else {
                    // MVP：所有类型统一转字符串
                    let val = format_array_value(array.as_ref(), row_idx);
                    row_obj.insert(col_name.clone(), Value::String(val));
                }
            }
            rows.push(Value::Object(row_obj));
        }
    }
    rows
}

/// 从 Arrow array 取第 i 个元素的字符串表示（MVP 版本）。
fn format_array_value(array: &dyn Array, i: usize) -> String {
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
        _ => {
            // fallback：用 debug 格式
            format!("{:?}", array)
        }
    }
}

// ===== 审计辅助函数（Plan3 九）=====

/// 记录导入操作的审计日志（post-commit，容错模式）。
pub(super) fn audit_import(
    server: &McpServer,
    target_table: &str,
    source: &str,
    format: &str,
    write_mode: &str,
    result: &str,
    rows: u64,
) {
    use crate::protocol::audit_log::AuditInput;
    let mut filters = std::collections::HashMap::new();
    filters.insert("source".into(), json!(source));
    filters.insert("format".into(), json!(format));
    filters.insert("write_mode".into(), json!(write_mode));

    // 🟡-18.112: 审计写入失败不再静默吞——对齐 dispatch_post.rs 的 error 日志模式（保持 fail-open）
    if let Err(e) = server.db.executor.audit_manager.audit(
        "migration-system",
        AuditInput {
            operation: "import",
            table: target_table,
            filters: &filters,
            result,
            rows_affected: rows,
            trace_id: None,
            ip: None,
            extend: None,
            new_value: None,
            old_value: None,
        },
    ) {
        tracing::error!(
            error = %e, table = target_table, source, rows,
            "audit log write failed; import executed but not recorded (compliance evidence lost)"
        );
    }
}

/// 记录本地化操作的审计日志（post-commit，容错模式）。
#[cfg(feature = "sql-compat")]
pub(super) fn audit_localize(
    server: &McpServer,
    pks_table: &str,
    external_table: &str,
    result: &str,
    rows: u64,
) {
    use crate::protocol::audit_log::AuditInput;
    let mut filters = std::collections::HashMap::new();
    filters.insert("external_table".into(), json!(external_table));

    // 🟡-18.112: 审计写入失败不再静默吞——对齐 dispatch_post.rs 的 error 日志模式（保持 fail-open）
    if let Err(e) = server.db.executor.audit_manager.audit(
        "migration-system",
        AuditInput {
            operation: "localize",
            table: pks_table,
            filters: &filters,
            result,
            rows_affected: rows,
            trace_id: None,
            ip: None,
            extend: None,
            new_value: None,
            old_value: None,
        },
    ) {
        tracing::error!(
            error = %e, table = pks_table, rows,
            "audit log write failed; localize executed but not recorded (compliance evidence lost)"
        );
    }
}
