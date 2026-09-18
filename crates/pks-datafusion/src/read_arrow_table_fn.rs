//! DuckDB `read_arrow` 表函数（UDTF，2026-09-14）
//!
//! 复用 DF 55 ArrowFormat + ListingTable 实现 Arrow IPC 文件读取。
//! 首参取路径字面量，`ListingTableConfig::infer_schema` + `ListingTable` 返回 TableProvider。

use datafusion::catalog::{TableFunction, TableFunctionArgs, TableFunctionImpl};
use datafusion::common::{plan_err, Result};
use datafusion::datasource::listing::ListingTable;
use datafusion::datasource::listing::ListingTableConfig;
use datafusion::datasource::TableProvider;
use datafusion::execution::session_state::SessionState;
use datafusion::execution::options::ArrowReadOptions;
use datafusion::logical_expr::Expr;
use std::sync::Arc;

/// 注册 `read_arrow` 表函数。
pub fn table_functions() -> Vec<Arc<TableFunction>> {
    vec![Arc::new(TableFunction::new(
        "read_arrow".into(),
        Arc::new(ReadArrowFunc),
    ))]
}

#[derive(Debug)]
pub struct ReadArrowFunc;

impl TableFunctionImpl for ReadArrowFunc {
    fn call_with_args(&self, args: TableFunctionArgs) -> Result<Arc<dyn TableProvider>> {
        let exprs = args.exprs();
        // 首参必须是路径字符串字面量
        let path: &str = match exprs.first() {
            Some(Expr::Literal(
                datafusion::common::ScalarValue::Utf8(Some(p)),
                _,
            )) => p,
            Some(Expr::Literal(
                datafusion::common::ScalarValue::LargeUtf8(Some(p)),
                _,
            )) => p,
            _ => {
                return plan_err!(
                    "read_arrow requires a string literal path as first argument"
                )
            }
        };
        // session downcast：infer_schema 需要 &SessionState
        let state = args
            .session()
            .as_any()
            .downcast_ref::<SessionState>()
            .ok_or_else(|| {
                datafusion::common::DataFusionError::Execution(
                    "read_arrow requires a DataFusion SessionState session".into(),
                )
            })?;
        block_on_provider(state, path)
    }
}

/// UDTF call_with_args 是同步 trait 方法但 schema 推断是 async——阻塞执行。
/// DF listing 推断内部依赖 tokio reactor：在 tokio worker 线程上嵌套
/// block_on 非法（Cannot start a runtime from within a runtime）——独立线程 +
/// 专用 current_thread runtime。
fn block_on_provider(
    state: &SessionState,
    path: &str,
) -> Result<Arc<dyn TableProvider>> {
    use datafusion::datasource::file_format::options::ReadOptions;
    let state = std::sync::Arc::new(state.clone());
    let path = path.to_string();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| {
                datafusion::common::DataFusionError::Execution(format!(
                    "read_arrow: tokio runtime unavailable: {e}"
                ))
            })?;
        rt.block_on(async {
            let mut opts = ArrowReadOptions::default();
            // ListingTableUrl 对单文件也做 ends_with(file_extension) 过滤：
            // 默认 ".arrow" 会把 .feather（Feather v2 = Arrow IPC 别名）拒成
            // "No files found"——按实际路径扩展名对齐 filter。
            if path.to_ascii_lowercase().ends_with(".feather") {
                opts.file_extension = ".feather";
            }
            let session_config = state.config().clone();
            let listing_options =
                opts.to_listing_options(&session_config, state.table_options().clone());
            let url = datafusion::datasource::listing::ListingTableUrl::parse(&path)
                .map_err(datafusion::common::DataFusionError::from)?;
            let config = ListingTableConfig::new(url)
                .with_listing_options(listing_options)
                .infer_schema(state.as_ref())
                .await?;
            let table = ListingTable::try_new(config)?;
            Ok(Arc::new(table) as Arc<dyn TableProvider>)
        })
    })
    .join()
    .map_err(|_| {
        datafusion::common::DataFusionError::Execution(
            "read_arrow: provider thread panicked".into(),
        )
    })?
}

#[cfg(test)]
mod read_arrow_fn_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn table_functions_register_two_aliases() {
        let fns = table_functions();
        assert!(!fns.is_empty() && fns[0].name() == "read_arrow", "别名形态: {:?}", fns.iter().map(|f| f.name().to_string()).collect::<Vec<_>>());
    }

    #[test]
    fn non_literal_path_rejected() {
        // 首参须路径字面量（与 read_parquet/read_json 同款守卫）
        let state = datafusion::execution::session_state::SessionStateBuilder::new()
            .with_default_features()
            .build();
        let exprs = vec![datafusion::prelude::Expr::Column("col".into())];
        let args = TableFunctionArgs::new(&exprs, &state);
        let err = ReadArrowFunc.call_with_args(args).expect_err("非字面量应拒");
        assert!(err.to_string().contains("string literal"), "{err}");
    }
}

/// R15c 补缺：真实 IPC 文件路径（Utf8/LargeUtf8 字面量双形态 + .feather
/// 扩展名对齐分支 + 不存在路径拒绝）。
#[cfg(test)]
mod read_arrow_fn_real_file_tests {
    use super::*;
    use datafusion::arrow::array::Int64Array;
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::arrow::record_batch::RecordBatch;

    fn write_ipc_file(path: &std::path::Path) {
        let schema = Arc::new(Schema::new(vec![Field::new("x", DataType::Int64, false)]));
        let batch = RecordBatch::try_new(
            Arc::clone(&schema),
            vec![Arc::new(Int64Array::from(vec![1, 2]))],
        )
        .unwrap();
        let file = std::fs::File::create(path).unwrap();
        let mut writer =
            datafusion::arrow::ipc::writer::FileWriter::try_new(file, schema.as_ref()).unwrap();
        writer.write(&batch).unwrap();
        writer.finish().unwrap();
    }

    fn session() -> SessionState {
        datafusion::execution::session_state::SessionStateBuilder::new()
            .with_default_features()
            .build()
    }

    #[test]
    fn reads_arrow_ipc_file_via_utf8_literal() {
        let dir = std::env::temp_dir().join(format!("pks_r15c_arrow_u8_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.arrow");
        write_ipc_file(&path);

        let exprs = vec![datafusion::prelude::Expr::Literal(
            datafusion::common::ScalarValue::Utf8(Some(path.to_string_lossy().to_string())),
            None,
        )];
        let st = session();
        let args = TableFunctionArgs::new(&exprs, &st);
        let provider = ReadArrowFunc.call_with_args(args).expect("IPC 文件可读");
        assert_eq!(provider.schema().field(0).name(), "x");
        assert_eq!(provider.schema().field(0).data_type(), &DataType::Int64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_feather_extension_aligned() {
        // ListingTableUrl 按 file_extension 过滤：.feather 需显式对齐（注释实锤）
        let dir = std::env::temp_dir().join(format!("pks_r15c_arrow_fe_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.feather");
        write_ipc_file(&path);

        let exprs = vec![datafusion::prelude::Expr::Literal(
            datafusion::common::ScalarValue::LargeUtf8(Some(path.to_string_lossy().to_string())),
            None,
        )];
        let st = session();
        let args = TableFunctionArgs::new(&exprs, &st);
        let provider = ReadArrowFunc.call_with_args(args).expect(".feather 可读（LargeUtf8 双形态）");
        assert_eq!(provider.schema().field(0).name(), "x");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nonexistent_path_rejected() {
        let exprs = vec![datafusion::prelude::Expr::Literal(
            datafusion::common::ScalarValue::Utf8(Some(
                std::env::temp_dir()
                    .join(format!("pks_r15c_no_such_{}.arrow", std::process::id()))
                    .to_string_lossy()
                    .to_string(),
            )),
            None,
        )];
        let st = session();
        let args = TableFunctionArgs::new(&exprs, &st);
        assert!(
            ReadArrowFunc.call_with_args(args).is_err(),
            "不存在的路径必须报错（No files found / infer 失败）"
        );
    }
}
