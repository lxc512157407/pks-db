use super::*;
/// 把 DataFusion 错误转为 PKS 错误（统一 map_err）。
pub(crate) fn df_err(e: datafusion::common::DataFusionError) -> crate::error::PksError {
    crate::error::PksError::DataFusion(e)
}

/// 校验导入文件路径，防止任意文件读（03-mcp 🟠-1）。
///
/// 防护策略：
/// 1. `canonicalize` 解析符号链接 + 相对路径 + `..` 越界 → 真实绝对路径
/// 2. 路径必须落在导入目录白名单内（`PKS_IMPORT_DIR` 环境变量，默认 `temp_dir()`）
/// 3. 符号链接被 canonicalize 展开，无法绕过
///
/// 默认白名单 = `std::env::temp_dir()`，与 upload 端点（`handle_import_upload`）
/// 生成的 `upload_<ts>_<nanos>` 临时文件同目录，保证现有"upload → preview → execute"
/// 流程不受影响。生产环境设 `PKS_IMPORT_DIR=/var/pks-import` 收紧范围。
pub fn validate_import_path(file_path: &str) -> PksResult<std::path::PathBuf> {
    let path = std::fs::canonicalize(file_path)
        .map_err(|e| PksError::ValidationError(format!("invalid or nonexistent path '{file_path}': {e}")))?;

    // 白名单根目录：优先 PKS_IMPORT_DIR，回退到 temp_dir（与 upload 一致）
    let import_root = match std::env::var("PKS_IMPORT_DIR") {
        Ok(dir) if !dir.is_empty() => std::fs::canonicalize(&dir).map_err(|e| {
            PksError::ValidationError(format!("PKS_IMPORT_DIR='{dir}' invalid or nonexistent: {e}"))
        })?,
        _ => std::env::temp_dir(),
    };

    if !path.starts_with(&import_root) {
        return Err(PksError::ValidationError(format!(
            "path outside import directory whitelist: {} is not within {} (set PKS_IMPORT_DIR to adjust the whitelist)",
            path.display(),
            import_root.display()
        )));
    }

    Ok(path)
}

/// 把文件解析成 Vec<RecordBatch>。
///
/// # 参数
/// - `ctx`: PKS DataFusion 会话（用于注册临时表 + 执行 `SELECT *`）
/// - `name`: 临时表名（内部使用，不暴露给用户）
/// - `path`: 文件路径
/// - `format`: `"csv" | "parquet" | "json" | "ndjson" | "xlsx"`
///
/// # 返回
/// `Vec<RecordBatch>`（空 vec 表示空文件）
pub async fn read_file(
    ctx: &PksSessionContext,
    name: &str,
    path: &str,
    format: &str,
) -> PksResult<Vec<RecordBatch>> {
    match format.to_lowercase().as_str() {
        #[cfg(feature = "excel-import")]
        "xlsx" | "xls" | "ods" => {
            // Excel 格式不走 DataFusion 注册，直接 calamine 读取
            read_excel(ctx, path, None).await
        }
        #[cfg(not(feature = "excel-import"))]
        "xlsx" | "xls" | "ods" => Err(PksError::ValidationError(format!(
            "Excel import not supported in this build (feature 'excel-import' disabled): {path}"
        ))),
        _ => {
            // 1. 注册为 DataFusion 外部表
            ctx.register_external_file(name, path, format)
                .await
                .map_err(df_err)?;

            // 2. 用 ctx.sql 执行 SELECT *（自动 register_all 后查询）
            let sql = format!("SELECT * FROM {}", quote_ident(name));
            let batches = ctx.sql(&sql).await.map_err(df_err)?;

            // 3. 自动注销临时表（保持 catalog 干净）
            let _ = ctx.session_context().deregister_table(name);

            Ok(batches)
        }
    }
}
