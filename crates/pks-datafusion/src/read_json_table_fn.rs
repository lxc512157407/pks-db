//! `read_json` / `read_json_auto` 表函数（UDTF，2026-09-14）
//!
//! 与 read_csv/read_arrow/read_parquet 同族：DF 55 内置 UDTF 只有 generate_series/range，
//! 无文件系表函数。本模块补 `read_json`/`read_json_auto`：首参取路径字面量，
//! `ListingTableConfig::infer_schema`（DF 原生 JSON/NDJSON schema 推断）+
//! `ListingTable` 返回 TableProvider。供 `COPY t FROM 'x.json' (FORMAT JSON)`
//! 方言重写（rewrite_copy_from_dialect）路由，与 COPY TO JSON（DF 原生）对称。
//!
//! DuckDB 兼容：注册 `read_json` 与 `read_json_auto`（同名等价，auto = 推断口径）。

use datafusion::catalog::{TableFunction, TableFunctionArgs, TableFunctionImpl};
use datafusion::common::{plan_err, Result};
use datafusion::datasource::listing::ListingTable;
use datafusion::datasource::listing::ListingTableConfig;
use datafusion::datasource::TableProvider;
use datafusion::execution::session_state::SessionState;
use datafusion::logical_expr::Expr;
use datafusion::prelude::JsonReadOptions;
use std::sync::Arc;

/// 注册 `read_json` 与 `read_json_auto`（同名等价注册，auto 即推断口径）。
pub fn table_functions() -> Vec<Arc<TableFunction>> {
    vec![
        Arc::new(TableFunction::new(
            "read_json".into(),
            Arc::new(ReadJsonFunc),
        )),
        Arc::new(TableFunction::new(
            "read_json_auto".into(),
            Arc::new(ReadJsonFunc),
        )),
    ]
}

#[derive(Debug)]
pub struct ReadJsonFunc;

impl TableFunctionImpl for ReadJsonFunc {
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
                    "read_json requires a string literal path as first argument"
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
                    "read_json requires a DataFusion SessionState session".into(),
                )
            })?;
        block_on_provider(state, path)
    }
}

/// UDTF call_with_args 是同步 trait 方法但 schema 推断是 async——阻塞执行。
/// DF listing 推断内部依赖 tokio reactor：在 tokio worker 线程上嵌套
/// block_on 非法——独立线程 + 专用 current_thread runtime（read_csv/read_arrow 同款）。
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
                    "read_json: tokio runtime unavailable: {e}"
                ))
            })?;
        rt.block_on(async {
            let mut opts = JsonReadOptions::default();
            // ListingTableUrl 对单文件也做 ends_with(file_extension) 过滤：
            // 默认 ".json" 会拒掉 .ndjson 别名——按实际路径扩展名对齐 filter
            // （read_arrow 的 .feather / read_parquet 的 .pq 教训）。
            let path_lower = path.to_ascii_lowercase();
            if path_lower.ends_with(".ndjson") {
                opts.file_extension = ".ndjson";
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
            "read_json: provider thread panicked".into(),
        )
    })?
}

#[cfg(test)]
mod read_json_fn_tests {
    use super::*;
    use datafusion::catalog::{TableFunctionImpl, TableFunctionArgs};

    fn session() -> SessionState {
        datafusion::execution::session_state::SessionStateBuilder::new()
            .with_default_features()
            .build()
    }

    fn utf8_lit(s: &str) -> Expr {
        Expr::Literal(datafusion::common::ScalarValue::Utf8(Some(s.into())), None)
    }

    #[tokio::test]
    async fn read_json_udtf_infers_ndjson_schema() {
        let dir = std::env::temp_dir().join("pks_readjson");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.ndjson");
        std::fs::write(&path, "{\"id\":1,\"name\":\"a\"}\n{\"id\":2,\"name\":\"b\"}\n").unwrap();

        let state = session();
        let exprs = vec![utf8_lit(&path.to_string_lossy())];
        let args = TableFunctionArgs::new(&exprs, &state);
        let provider = ReadJsonFunc.call_with_args(args).expect("udtf call");
        let schema = provider.schema();
        let names: Vec<&str> = schema.fields().iter().map(|f| f.name().as_str()).collect();
        assert!(names.contains(&"id") && names.contains(&"name"), "{names:?}");
    }

    #[tokio::test]
    async fn read_json_udtf_rejects_non_literal_path() {
        let state = session();
        // 非字面量（列引用）→ plan_err
        let exprs = vec![Expr::Column("col".into())];
        let args = TableFunctionArgs::new(&exprs, &state);
        let err = ReadJsonFunc.call_with_args(args).expect_err("非字面量应拒");
        assert!(err.to_string().contains("string literal"), "{err}");
    }

    #[test]
    fn table_functions_registers_both_aliases() {
        let fns = table_functions();
        assert_eq!(fns.len(), 2, "read_json + read_json_auto");
        let names: Vec<String> = fns.iter().map(|f| f.name().to_string()).collect();
        assert!(names.contains(&"read_json".to_string()));
        assert!(names.contains(&"read_json_auto".to_string()));
    }
}
