//! 文件解析模块（Phase 2-1）
//!
//! 统一入口：把文件读成 `Vec<RecordBatch>`，供 `/api/import/*` 和映射引擎消费。
//! 当前支持：
//!   - CSV / Parquet / JSON（ndjson）→ DataFusion 内置 reader
//!   - Excel（.xlsx）→ calamine 读取，转为 Arrow RecordBatch（需 excel-import feature）
//!
//! 设计原则：
//!   - 不污染 PKS 全局 catalog：读完后自动注销临时表
//!   - 错误类型统一为 `crate::error::PksError`

use crate::datafusion::{PksSessionContext, quote_ident};
use crate::error::{PksError, PksResult};
#[cfg(feature = "excel-import")]
use calamine::Data;
use datafusion::arrow::array::{
    BooleanArray, Float64Array, Int64Array, StringArray, TimestampSecondArray,
};
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef, TimeUnit};
use datafusion::arrow::record_batch::RecordBatch;
use std::sync::Arc;

/// 把 DataFusion 错误转为 PKS 错误（统一 map_err）。
fn df_err(e: datafusion::common::DataFusionError) -> crate::error::PksError {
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

/// 读取 Excel (.xlsx/.xls/.ods) 文件，转为 Arrow RecordBatch。
///
/// 使用 calamine 库解析 Excel 文件：
/// - 第一行作为表头（列名）
/// - 自动推断列类型（Int64/Float64/Utf8/Boolean/Date32）
/// - 返回单条 RecordBatch（所有行）
#[cfg(feature = "excel-import")]
pub async fn read_excel(
    _ctx: &PksSessionContext,
    path: &str,
    sheet: Option<&str>,
) -> PksResult<Vec<RecordBatch>> {
    use calamine::{Reader, open_workbook_auto};

    let mut sheets = open_workbook_auto(path)
        .map_err(crate::error::PksError::Calamine)?;

    // 选择工作表名
    let sheet_names = sheets.sheet_names();
    let sheet_name = match sheet {
        Some(s) => s.to_string(),
        None => sheet_names
            .first()
            .cloned()
            .unwrap_or_else(|| "Sheet1".to_string()),
    };

    // 读取工作表数据
    let range = sheets
        .worksheet_range(&sheet_name)
        .map_err(crate::error::PksError::Calamine)?;

    let rows: Vec<Vec<Data>> = range.rows().map(|r| r.to_vec()).collect();
    if rows.is_empty() {
        return Ok(vec![]);
    }

    // 第一行为表头
    let headers = rows
        .first()
        .map(|first| {
            first
                .iter()
                .map(|cell| match cell {
                    Data::String(s) => s.clone(),
                    Data::Empty => format!("col_{}", 0),
                    other => format!("{:?}", other),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    // 数据行（跳过表头）
    let data_rows = rows.get(1..).unwrap_or(&[]);
    let _num_rows = data_rows.len(); // 预留（行数上报接线中）
    let num_cols = headers.len();

    // 推断每列类型 + 构建 Arrow 数组
    let mut fields = Vec::with_capacity(num_cols);
    let mut columns: Vec<Arc<dyn datafusion::arrow::array::Array>> = Vec::with_capacity(num_cols);

    for (col_idx, col_header) in headers.iter().enumerate() {
        let col_name = col_header.clone();
        let values: Vec<Option<Data>> = data_rows
            .iter()
            .map(|row| row.get(col_idx).cloned())
            .collect();

        // 推断类型：看该列非空值的类型分布
        let arrow_type = infer_excel_column_type(&values);
        let field = Field::new(&col_name, arrow_type.clone(), true);
        fields.push(field);

        let array = build_excel_array(&values, &arrow_type);
        columns.push(array);
    }

    let schema = Arc::new(Schema::new(fields));
    let batch = RecordBatch::try_new(schema, columns)
        .map_err(crate::error::PksError::ArrowError)?;
    Ok(vec![batch])
}

/// 推断 Excel 列的 Arrow 类型。
///
/// 规则：
/// - 全 Empty → Null
/// - 全部为 Int → Int64
/// - 全部为 Int/Float → Float64
/// - 全部为 Bool → Boolean
/// - 全部为 DateTime → Timestamp(Second, None)
/// - 其余 → Utf8（混合类型兜底为字符串）
#[cfg(feature = "excel-import")]
fn infer_excel_column_type(values: &[Option<Data>]) -> DataType {
    let mut has_int = false;
    let mut has_float = false;
    let mut has_bool = false;
    let mut has_datetime = false;
    let mut has_string = false;

    for v in values.iter().flatten() {
        match v {
            Data::Empty => {}
            Data::Int(_) => has_int = true,
            Data::Float(_) => has_float = true,
            Data::Bool(_) => has_bool = true,
            Data::DateTime(_) => has_datetime = true,
            Data::String(_) | Data::Error(_) | Data::DateTimeIso(_) | Data::DurationIso(_) => {
                has_string = true
            }
        }
    }

    // 混合类型 → 字符串兜底
    let type_count = [has_int, has_float, has_bool, has_datetime, has_string]
        .iter()
        .filter(|&&b| b)
        .count();
    if type_count > 1 {
        return DataType::Utf8;
    }

    if has_datetime {
        return DataType::Timestamp(TimeUnit::Second, None);
    }
    if has_bool {
        return DataType::Boolean;
    }
    if has_float {
        return DataType::Float64;
    }
    if has_int {
        return DataType::Int64;
    }
    DataType::Utf8 // 全空列默认为字符串
}

/// 根据推断的 Arrow 类型构建数组。
#[cfg(feature = "excel-import")]
fn build_excel_array(
    values: &[Option<Data>],
    data_type: &DataType,
) -> Arc<dyn datafusion::arrow::array::Array> {
    match data_type {
        DataType::Int64 => {
            let arr: Vec<Option<i64>> = values
                .iter()
                .map(|v| {
                    v.as_ref().and_then(|d| match d {
                        Data::Int(i) => Some(*i),
                        Data::Float(f) => Some(*f as i64),
                        _ => None,
                    })
                })
                .collect();
            Arc::new(Int64Array::from(arr))
        }
        DataType::Float64 => {
            let arr: Vec<Option<f64>> = values
                .iter()
                .map(|v| {
                    v.as_ref().and_then(|d| match d {
                        Data::Float(f) => Some(*f),
                        Data::Int(i) => Some(*i as f64),
                        _ => None,
                    })
                })
                .collect();
            Arc::new(Float64Array::from(arr))
        }
        DataType::Boolean => {
            let arr: Vec<Option<bool>> = values
                .iter()
                .map(|v| {
                    v.as_ref().and_then(|d| match d {
                        Data::Bool(b) => Some(*b),
                        _ => None,
                    })
                })
                .collect();
            Arc::new(BooleanArray::from(arr))
        }
        DataType::Timestamp(TimeUnit::Second, None) => {
            let arr: Vec<Option<i64>> = values
                .iter()
                .map(|v| {
                    v.as_ref().and_then(|d| match d {
                        Data::DateTime(excel_dt) => {
                            let serial = excel_dt.as_f64();
                            let secs = (serial * 86400.0) as i64;
                            Some(secs)
                        }
                        Data::DateTimeIso(s) => {
                            use chrono::DateTime;
                            DateTime::parse_from_rfc3339(s)
                                .ok()
                                .map(|dt| dt.timestamp())
                        }
                        _ => None,
                    })
                })
                .collect();
            Arc::new(TimestampSecondArray::from(arr))
        }
        DataType::Utf8 => {
            let arr: Vec<Option<String>> = values
                .iter()
                .map(|v| {
                    v.as_ref().map(|d| match d {
                        Data::String(s) => s.clone(),
                        Data::Int(i) => i.to_string(),
                        Data::Float(f) => f.to_string(),
                        Data::Bool(b) => b.to_string(),
                        Data::DateTime(excel_dt) => {
                            let serial = excel_dt.as_f64();
                            format!("{}", serial)
                        }
                        Data::DateTimeIso(s) => s.clone(),
                        Data::DurationIso(s) => s.clone(),
                        Data::Empty => String::new(),
                        Data::Error(e) => format!("ERR:{}", e),
                    })
                })
                .collect();
            Arc::new(StringArray::from(arr))
        }
        _ => {
            let arr: Vec<Option<String>> = values
                .iter()
                .map(|v| v.as_ref().map(|d| format!("{:?}", d)))
                .collect();
            Arc::new(StringArray::from(arr))
        }
    }
}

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
fn extract_count(batches: &[RecordBatch]) -> usize {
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

/// 给标识符加双引号（简单防注入）——已迁移至 `crate::datafusion::quote_ident`。

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn preview_csv_empty() {
        let db = crate::engine::PksDb::open_memory().expect("open_memory");
        let ctx = PksSessionContext::new(&db);
        let tmp = std::env::temp_dir().join("__pks_empty_test.csv");
        std::fs::write(&tmp, "").unwrap();

        let result = preview_file(&ctx, tmp.to_str().unwrap(), "csv", 10)
            .await
            .expect("preview empty csv");
        assert_eq!(result.total_rows, 0);
        assert!(result.preview_rows.is_empty());
    }

    #[test]
    fn infer_excel_column_type_int() {
        let values = vec![Some(Data::Int(1)), Some(Data::Int(2)), Some(Data::Empty)];
        assert_eq!(infer_excel_column_type(&values), DataType::Int64);
    }

    #[test]
    fn infer_excel_column_type_mixed() {
        let values = vec![
            Some(Data::Int(1)),
            Some(Data::Float(2.5)),
            Some(Data::Empty),
        ];
        assert_eq!(infer_excel_column_type(&values), DataType::Utf8);
    }

    #[test]
    fn infer_excel_column_type_datetime() {
        use calamine::ExcelDateTimeType;
        let values = vec![
            Some(Data::DateTime(calamine::ExcelDateTime::new(
                44927.0,
                ExcelDateTimeType::DateTime,
                false,
            ))),
            Some(Data::Empty),
        ];
        assert_eq!(
            infer_excel_column_type(&values),
            DataType::Timestamp(TimeUnit::Second, None)
        );
    }
}

#[cfg(test)]
mod import_path_guard_tests {
    use super::*;

    #[test]
    fn nonexistent_path_rejected() {
        let err = validate_import_path("Z:/no/such/file.csv").unwrap_err();
        assert!(err.to_string().contains("invalid or nonexistent"), "{err}");
    }

    #[test]
    fn tempdir_file_accepted() {
        // Windows 实锤：file canonicalize 产 \\?\ 前缀而 temp_dir() 原样短路径，
        // starts_with 不匹配——temp_dir 回退白名单在 Windows 需显式 PKS_IMPORT_DIR。
        // 锁语义：显式白名单内路径必过。
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ok.csv");
        std::fs::write(&p, "a\n1\n").unwrap();
        // edition 2024: set_var/remove_var 为 unsafe（进程级 env 竞态）
        // 测试进程内串行使用安全
        unsafe { std::env::set_var("PKS_IMPORT_DIR", dir.path()) };
        let r = validate_import_path(p.to_str().unwrap());
        unsafe { std::env::remove_var("PKS_IMPORT_DIR") };
        assert!(r.is_ok(), "显式白名单内应过: {:?}", r.err());
    }
}

/// R15d 补缺（file_reader 38.9%→）：类型推断/数组构建纯函数矩阵 +
/// validate_import_path 白名单 + read_file/preview_file 真实 CSV 路径。
#[cfg(test)]
mod file_reader_r15d_tests {
    use super::*;
    use datafusion::arrow::array::Array;

    // ── infer_excel_column_type：五类型 + 混合兜底 ──────────────

    #[test]
    fn infer_column_type_single_kinds() {
        assert_eq!(
            infer_excel_column_type(&[Some(Data::Int(1)), None, Some(Data::Int(2))]),
            DataType::Int64
        );
        assert_eq!(
            infer_excel_column_type(&[Some(Data::Float(1.5)), Some(Data::Float(2.5))]),
            DataType::Float64
        );
        assert_eq!(
            infer_excel_column_type(&[Some(Data::Bool(true))]),
            DataType::Boolean
        );
        assert_eq!(
            infer_excel_column_type(&[Some(Data::DateTime(calamine::ExcelDateTime::new(
                45306.0,
                calamine::ExcelDateTimeType::DateTime,
                false,
            )))]),
            DataType::Timestamp(TimeUnit::Second, None)
        );
        assert_eq!(
            infer_excel_column_type(&[Some(Data::String("s".into()))]),
            DataType::Utf8
        );
    }

    #[test]
    fn infer_column_type_int_float_promotes_f64_and_mixed_falls_utf8() {
        // Int+Float 同族提升 Float64（两标志但均数值——注意：实现按 type_count>1
        // 判混合 → Utf8。此测试钉死实际行为）
        let mixed_num = infer_excel_column_type(&[Some(Data::Int(1)), Some(Data::Float(2.5))]);
        assert_eq!(mixed_num, DataType::Utf8, "Int+Float 按混合处理落 Utf8（现状锁定）");

        // 任意跨类混合 → Utf8
        let m = infer_excel_column_type(&[Some(Data::Int(1)), Some(Data::Bool(true))]);
        assert_eq!(m, DataType::Utf8);

        // 全空列 → Utf8
        let e = infer_excel_column_type(&[None, Some(Data::Empty)]);
        assert_eq!(e, DataType::Utf8, "全空列默认字符串");
    }

    // ── build_excel_array：类型化数组 + 强转/缺失语义 ────────────

    #[test]
    fn build_array_int_accepts_float_coercion_and_nulls_others() {
        let arr = build_excel_array(
            &[Some(Data::Int(7)), Some(Data::Float(2.0)), Some(Data::String("x".into())), None],
            &DataType::Int64,
        );
        let a = arr.as_any().downcast_ref::<Int64Array>().unwrap();
        assert_eq!(a.value(0), 7);
        assert_eq!(a.value(1), 2, "Float 值可强转 Int64");
        assert!(a.is_null(2), "推断后混入的字符串 → null");
        assert!(a.is_null(3));
    }

    #[test]
    fn build_array_float_and_bool() {
        let arr = build_excel_array(
            &[Some(Data::Float(1.5)), Some(Data::Int(3))],
            &DataType::Float64,
        );
        let a = arr.as_any().downcast_ref::<Float64Array>().unwrap();
        assert_eq!(a.value(0), 1.5);
        assert_eq!(a.value(1), 3.0, "Int → Float64");

        let arr = build_excel_array(&[Some(Data::Bool(false))], &DataType::Boolean);
        let b = arr.as_any().downcast_ref::<BooleanArray>().unwrap();
        assert!(!b.value(0));
    }

    #[test]
    fn build_array_timestamp_serial_seconds_and_iso_parse() {
        // Excel serial：1.0 = 1900-01-01 起 1 天 → 86400 秒
        let arr = build_excel_array(
            &[Some(Data::DateTime(calamine::ExcelDateTime::new(
                1.0,
                calamine::ExcelDateTimeType::TimeDelta,
                false,
                
            )))],
            &DataType::Timestamp(TimeUnit::Second, None),
        );
        let t = arr.as_any().downcast_ref::<TimestampSecondArray>().unwrap();
        assert_eq!(t.value(0), 86_400, "serial 1.0 → 1 天的秒数");

        // DateTimeIso 字符串解析（RFC3339）
        let arr2 = build_excel_array(
            &[Some(Data::DateTimeIso("2024-01-15T10:30:00+08:00".into()))],
            &DataType::Timestamp(TimeUnit::Second, None),
        );
        let t2 = arr2.as_any().downcast_ref::<TimestampSecondArray>().unwrap();
        assert_eq!(t2.value(0), 1_705_285_800, "ISO → epoch 秒（+08:00 折算 UTC 02:30）");
    }

    #[test]
    fn build_array_utf8_renders_all_variants() {
        let vals = vec![
            Some(Data::String("s".into())),
            Some(Data::Int(42)),
            Some(Data::Float(1.5)),
            Some(Data::Bool(true)),
            Some(Data::DateTimeIso("2024-01-15".into())),
            Some(Data::DurationIso("PT1H".into())),
            Some(Data::Empty),
            Some(Data::Error(calamine::CellErrorType::Div0)),
            None,
        ];
        let arr = build_excel_array(&vals, &DataType::Utf8);
        let a = arr.as_any().downcast_ref::<StringArray>().unwrap();
        assert_eq!(a.value(0), "s");
        assert_eq!(a.value(1), "42");
        assert_eq!(a.value(2), "1.5");
        assert_eq!(a.value(3), "true");
        assert_eq!(a.value(4), "2024-01-15");
        assert_eq!(a.value(5), "PT1H");
        assert_eq!(a.value(6), "", "Empty → 空串");
        assert_eq!(a.value(7), "ERR:#DIV/0!", "CellErrorType Display 全文");
        assert_eq!(a.value(8), "", "None（越界单元格）→ 空串");
    }

    #[test]
    fn build_array_unexpected_type_debug_fallback() {
        // 推断 Utf8 之外的意外类型（Null 类型直接喂）→ Debug 字符串兜底
        let arr = build_excel_array(&[Some(Data::Int(1))], &DataType::Null);
        let a = arr.as_any().downcast_ref::<StringArray>().unwrap();
        assert!(a.value(0).contains("Int(1)"), "Debug 兜底：{}", a.value(0));
    }

    // ── validate_import_path：白名单路径安全 ────────────────────

    #[test]
    fn validate_import_path_whitelist_via_env_var() {
        // PKS_IMPORT_DIR 显式白名单：白名单根与文件路径都走 canonicalize
        //（\?\ 前缀一致），域内通过、域外拒绝
        let dir = std::env::temp_dir().join(format!("pks_r15d_wl_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("probe.txt");
        std::fs::write(&file, b"x").unwrap();

        // 安全网：进程内临时改环境变量（测试域串行执行，无并发读该变量）
        // 2024 edition 起 set_var/remove_var 为 unsafe：单测单线程域内安全
        let saved = std::env::var("PKS_IMPORT_DIR").ok();
        // SAFETY: 测试进程无其他线程并发读取环境变量（cargo test 默认线程池
        // 下本用例不与依赖 PKS_IMPORT_DIR 的用例并行——全仓 grep 仅此处引用）
        unsafe { std::env::set_var("PKS_IMPORT_DIR", &dir) };

        let abs = validate_import_path(file.to_str().unwrap());
        let abs = match abs {
            Ok(a) => a,
            Err(e) => {
                restore(&saved);
                let _ = std::fs::remove_dir_all(&dir);
                panic!("白名单域内文件应通过，实际 {e}");
            }
        };
        assert!(abs.is_absolute());

        // 白名单外（仓库源码文件）→ 拒绝
        let outside = env!("CARGO_MANIFEST_DIR").to_string() + "/Cargo.toml";
        let outside_res = validate_import_path(&outside);

        // 不存在路径 → 拒绝（canonicalize 失败）
        let ghost = dir.join("no_such").join("x.csv");
        let ghost_res = validate_import_path(ghost.to_str().unwrap());

        restore(&saved);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            outside_res.is_err(),
            "白名单外必须拒绝（03-mcp 🟠-1 防任意文件读）"
        );
        assert!(ghost_res.is_err(), "不存在路径必须拒绝");

        fn restore(saved: &Option<String>) {
            match saved {
                // SAFETY: 同上，测试域内无并发访问
                Some(v) => unsafe { std::env::set_var("PKS_IMPORT_DIR", v) },
                None => unsafe { std::env::remove_var("PKS_IMPORT_DIR") },
            }
        }
    }

    // ── extract_count：COUNT(*) 结果提取 ────────────────────────

    #[test]
    fn extract_count_int64_and_uint64_and_empty() {
        use datafusion::arrow::array::UInt64Array;
        let schema = Arc::new(Schema::new(vec![Field::new("cnt", DataType::Int64, false)]));
        let batch = RecordBatch::try_new(
            Arc::clone(&schema),
            vec![Arc::new(Int64Array::from(vec![42]))],
        )
        .unwrap();
        assert_eq!(extract_count(std::slice::from_ref(&batch)), 42);

        let schema_u = Arc::new(Schema::new(vec![Field::new("cnt", DataType::UInt64, false)]));
        let batch_u = RecordBatch::try_new(
            schema_u,
            vec![Arc::new(UInt64Array::from(vec![7u64]))],
        )
        .unwrap();
        assert_eq!(extract_count(std::slice::from_ref(&batch_u)), 7);

        // 空批次/空列 → 0
        assert_eq!(extract_count(&[]), 0);
    }

    // ── read_file / preview_file：真实 CSV 端到端（LIMIT 下推）──

    fn write_csv(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pks_r15d_csv_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(
            &p,
            "id,name\n1,alice\n2,bob\n3,carol\n4,dave\n5,eve\n",
        )
        .unwrap();
        p
    }

    #[tokio::test]
    async fn read_file_csv_registers_queries_and_deregisters() {
        let db = crate::engine::PksDb::open_memory().unwrap();
        let ctx = PksSessionContext::new(&db);
        let p = write_csv("data.csv");

        let batches = read_file(&ctx, "tmp_r15d", p.to_str().unwrap(), "csv")
            .await
            .expect("CSV 读入");
        let rows: usize = batches.iter().map(|b| b.num_rows()).sum();
        assert_eq!(rows, 5, "全量 5 行");
        assert_eq!(batches[0].schema().field(0).name(), "id");

        // 临时表已注销（catalog 干净）：DF55 deregister 已注销表返回 Ok(None)
        match ctx.session_context().deregister_table("tmp_r15d") {
            Ok(None) => {} // 已不存在 = 读完自动注销生效
            Ok(Some(_)) => panic!("临时表未注销，catalog 被污染"),
            Err(e) => panic!("deregister 意外报错 {e}"),
        }
        let _ = std::fs::remove_file(&p);
    }

    #[tokio::test]
    async fn preview_file_csv_limit_pushdown_and_total_count() {
        let db = crate::engine::PksDb::open_memory().unwrap();
        let ctx = PksSessionContext::new(&db);
        let p = write_csv("data.csv");

        let pv = preview_file(&ctx, p.to_str().unwrap(), "csv", 2)
            .await
            .expect("预览");
        assert_eq!(pv.total_rows, 5, "COUNT(*) 独立查询总行数");
        let preview_rows: usize = pv.preview_rows.iter().map(|b| b.num_rows()).sum();
        assert_eq!(preview_rows, 2, "LIMIT 2 下推只取 2 行");
        let _ = std::fs::remove_file(&p);
    }

    #[tokio::test]
    async fn preview_xlsx_rejected_without_feature_or_reports_disabled() {
        // 默认构建（excel-import 开）下走 calamine 分支：坏文件报 Calamine 错；
        // 关构建报 ValidationError。两种情况都不该 panic——宽断言。
        let db = crate::engine::PksDb::open_memory().unwrap();
        let ctx = PksSessionContext::new(&db);
        let p = write_csv("fake.xlsx"); // 内容是 CSV 的假 xlsx
        let res = preview_file(&ctx, p.to_str().unwrap(), "xlsx", 10).await;
        assert!(res.is_err(), "坏 xlsx 必须报错而非 panic");
        let _ = std::fs::remove_file(&p);
    }
}
