use super::*;
/// 读取文件并只返回 schema + 前 N 行（预览用）。
///
/// Phase 2-3 `/api/import/preview` 直接调用此函数。
///
/// A2 LIMIT 下推：对 CSV/Parquet/JSON 格式，把 `LIMIT N` 下推进 SQL，
/// 避免把整个文件物化进内存；总行数用 `COUNT(*)` 单独查询。
/// Excel（calamine）无法下推 LIMIT，仍读全量后截取。
pub async fn preview_file(
    ctx: &PksSessionContext,
    path: &str,
    format: &str,
    limit: usize,
) -> PksResult<PreviewResult> {
    match format.to_lowercase().as_str() {
        #[cfg(feature = "excel-import")]
        "xlsx" | "xls" | "ods" => {
            // ⚠️ Excel 全量物化是 calamine 0.26 的库限制（#11）：
            // `open_workbook_auto` → `worksheet_range` 把整张 sheet 解码进内存的 `Range<Data>`，
            // 无流式/惰性读盘 API。`build_excel_array` 的 6 处 collect 是 Arrow 列存构造 +
            // 类型推断（需扫全列）的固有需求。Rust 生态无成熟流式 Excel 读库。
            // 保护：超阈值的 Excel 拒绝预览（避免大文件 OOM），提示用户用导入而非预览。
            const EXCEL_PREVIEW_MAX_BYTES: u64 = 50 * 1024 * 1024; // 50MB
            let file_size = match std::fs::metadata(path) {
                Ok(m) => m.len(),
                Err(e) => {
                    return Err(crate::error::PksError::Io(e));
                }
            };
            if file_size > EXCEL_PREVIEW_MAX_BYTES {
                return Err(crate::error::PksError::StorageError(format!(
                    "Excel preview limited to {EXCEL_PREVIEW_MAX_BYTES}MB (current {file_size} bytes)"
                )));
            }

            // Excel 无法下推 LIMIT，读全量后截取
            let batches = read_excel(ctx, path, None).await?;
            let total_rows: usize = batches.iter().map(|b| b.num_rows()).sum();

            let mut preview_batches = Vec::with_capacity(batches.len());
            let mut remaining = limit;
            for batch in batches {
                if remaining == 0 {
                    break;
                }
                let nrows = batch.num_rows();
                if nrows <= remaining {
                    preview_batches.push(batch);
                    remaining -= nrows;
                } else {
                    preview_batches.push(batch.slice(0, remaining));
                    remaining = 0;
                }
            }

            let schema = preview_batches
                .first()
                .map(|b| b.schema())
                .unwrap_or_else(|| Arc::new(datafusion::arrow::datatypes::Schema::empty()));

            Ok(PreviewResult {
                schema,
                preview_rows: preview_batches,
                total_rows,
            })
        }
        #[cfg(not(feature = "excel-import"))]
        "xlsx" | "xls" | "ods" => Err(PksError::ValidationError(format!(
            "Excel preview not supported in this build (feature 'excel-import' disabled): {path}"
        ))),
        _ => {
            // CSV/Parquet/JSON：注册临时表 + LIMIT 下推 + COUNT(*)
            let name = "_preview_tmp";
            ctx.register_external_file(name, path, format)
                .await
                .map_err(df_err)?;

            // LIMIT 下推：只读前 N 行
            let preview_sql = format!("SELECT * FROM {} LIMIT {}", quote_ident(name), limit);
            let preview_batches = match ctx.sql(&preview_sql).await {
                Ok(b) => b,
                Err(e) => {
                    let _ = ctx.session_context().deregister_table(name);
                    return Err(df_err(e));
                }
            };

            // COUNT(*) 获取总行数（失败时回退到 preview 行数）
            let count_sql = format!("SELECT COUNT(*) AS cnt FROM {}", quote_ident(name));
            let total_rows = match ctx.sql(&count_sql).await {
                Ok(cb) => extract_count(&cb),
                Err(_) => preview_batches.iter().map(|b| b.num_rows()).sum(),
            };

            let _ = ctx.session_context().deregister_table(name);

            let schema = preview_batches
                .first()
                .map(|b| b.schema())
                .unwrap_or_else(|| Arc::new(datafusion::arrow::datatypes::Schema::empty()));

            Ok(PreviewResult {
                schema,
                preview_rows: preview_batches,
                total_rows,
            })
        }
    }
}

/// 从 `SELECT COUNT(*)` 的结果批次中提取行数（支持 Int64/UInt64）。
pub(crate) fn extract_count(batches: &[RecordBatch]) -> usize {
    batches
        .iter()
        .find_map(|b| {
            if b.num_columns() == 0 || b.num_rows() == 0 {
                return None;
            }
            use datafusion::arrow::array::AsArray;
            let col = b.column(0);
            match col.data_type() {
                DataType::Int64 => Some(
                    col.as_primitive::<datafusion::arrow::datatypes::Int64Type>()
                        .value(0) as usize,
                ),
                DataType::UInt64 => Some(
                    col.as_primitive::<datafusion::arrow::datatypes::UInt64Type>()
                        .value(0) as usize,
                ),
                _ => None,
            }
        })
        .unwrap_or(0)
}

/// 预览结果（schema + 前 N 行 + 总行数）。
pub struct PreviewResult {
    pub schema: SchemaRef,
    pub preview_rows: Vec<RecordBatch>,
    pub total_rows: usize,
}
