//! 外部源注册（自 external.rs 1:1 下沉）：file/db/infer_schema/wrap。

//! 外部数据源全链（自 context.rs 1:1 下沉）：file/db 注册、meta 管理、schema 推断、连接测试。

use crate::datafusion::foreign_provider::{
    ExternalSourceKind, ForeignTableMeta, ForeignTableProvider,
};
use crate::datafusion::pks_provider::PksTableProvider;
use crate::engine::PksDb;
use crate::entity::EntityDef;
use crate::storage::pks_backend::StorageBackend;
use datafusion::catalog::TableProvider;
use datafusion::execution::session_state::{SessionState, SessionStateBuilder};
use datafusion::prelude::SessionContext;
use std::sync::{Arc, RwLock};
#[cfg(feature = "sql-compat")]
use crate::sql_compat::functions::*;

use super::PksSessionContext;

impl PksSessionContext {


    /// 注册外部文件（CSV/Parquet/JSON/Arrow）为 DataFusion 外部表。
    ///
    /// 注册后可通过 SQL 直接查询外部文件，例如：
    /// ```sql
    /// SELECT * FROM my_external_file WHERE amount > 100;
    /// ```
    ///
    /// 路径A（一次性迁移）和路径B（联邦查询）都先调用此方法注册外部源。
    pub async fn register_external_file(
        &self,
        name: &str,
        file_path: &str,
        format: &str,
    ) -> datafusion::common::Result<()> {
        // 用 DataFusion 47 内置 reader 注册文件（CsvReadOptions 等位于 prelude）
        use datafusion::execution::options::ArrowReadOptions;
        use datafusion::prelude::{CsvReadOptions, JsonReadOptions, ParquetReadOptions};
        match format.to_lowercase().as_str() {
            "csv" => {
                self.ctx
                    .register_csv(name, file_path, CsvReadOptions::new())
                    .await?;
            }
            "parquet" => {
                self.ctx
                    .register_parquet(name, file_path, ParquetReadOptions::default())
                    .await?;
            }
            "json" | "ndjson" => {
                self.ctx
                    .register_json(name, file_path, JsonReadOptions::default())
                    .await?;
            }
            "arrow" => {
                self.ctx
                    .register_arrow(name, file_path, ArrowReadOptions::default())
                    .await?;
            }
            _ => {
                return Err(datafusion::common::DataFusionError::Configuration(format!(
                    "Unsupported file format: {} (supported: csv, parquet, json, arrow)",
                    format
                )));
            }
        }

        // 记录外部表元数据
        let kind = match format.to_lowercase().as_str() {
            "csv" => ExternalSourceKind::Csv {
                path: file_path.into(),
            },
            "parquet" => ExternalSourceKind::Parquet {
                path: file_path.into(),
            },
            "json" | "ndjson" => ExternalSourceKind::Json {
                path: file_path.into(),
            },
            "arrow" => ExternalSourceKind::Arrow {
                path: file_path.into(),
            },
            _ => unreachable!(),
        };
        let meta = ForeignTableMeta {
            source_id: name.into(),
            source_table: file_path.into(),
            pks_table: name.into(),
            kind: Some(kind),
            localized: false,
            ..Default::default()
        };
        self.wrap_foreign_provider(name, meta).await?;
        Ok(())
    }

    /// 把 catalog 中**已注册的原生 provider**（ListingTable / 任何 `register_csv` 等产物）
    /// 替换为 `ForeignTableProvider` 包装器，并登记到 `foreign_providers` 映射。
    ///
    /// 实现步骤（幂等、对 DataFusion catalog 透明）：
    /// 1. `table_provider(name)` 取出已注册的原生 provider；
    /// 2. `deregister_table(name)` 摘除原生条目；
    /// 3. 包成 `ForeignTableProvider::new(raw, meta)`，重新 `register_table`；
    /// 4. 在 `foreign_providers` + `foreign_tables` 两个映射中登记。
    ///
    /// 调用方必须先用 `register_csv/parquet/json`（或等价方式）把原生 provider 放进 catalog，
    /// 否则步骤 1 取不到 provider，将回退为仅登记元数据（无 swap 能力，记 warn）。
    pub(crate) async fn wrap_foreign_provider(
        &self,
        name: &str,
        meta: ForeignTableMeta,
    ) -> datafusion::common::Result<()> {
        let raw = self.ctx.table_provider(name).await.ok();
        if let Some(raw_provider) = raw {
            // 摘除原生条目，换上 ForeignTableProvider 包装器
            self.ctx.deregister_table(name)?;
            let ftp = Arc::new(ForeignTableProvider::new(raw_provider, meta.clone()));
            self.ctx
                .register_table(name.to_string(), Arc::clone(&ftp) as Arc<dyn TableProvider>)?;
            self.foreign_providers.insert(name.to_string(), ftp);
        } else {
            // 原生 provider 未进 catalog（罕见：格式不支持 / 注册失败被吞）→ 仅记元数据
            tracing::warn!(
                table = name,
                "wrap_foreign_provider: no native provider in catalog, metadata only (no swap_to_local)"
            );
        }
        self.foreign_tables
            .insert(name.to_string(), Arc::new(RwLock::new(meta)));
        Ok(())
    }

    /// 注册外部数据库表为 DataFusion 外部表。
    ///
    /// 启用 `external-tables` feature 时，真正通过 PG/MySQL/SQLite TableProvider 连接；
    /// 否则只记录元数据（骨架模式，后续由别处补全 catalog 注册）。
    /// （注释撒谎清扫 2026-09-09：原声称的 `datafusion-table-providers` 是依赖 crate 名，
    /// 非 pks-db feature 门控名；实际门控为 `external-tables`。）
    pub async fn register_external_db(
        &self,
        name: &str,
        kind: ExternalSourceKind,
    ) -> datafusion::common::Result<()> {
        let (source_table, pks_table) = match &kind {
            ExternalSourceKind::Postgres { table, .. }
            | ExternalSourceKind::MySql { table, .. }
            | ExternalSourceKind::Sqlite { table, .. }
            | ExternalSourceKind::Generic { table, .. } => (table.clone(), name.into()),
            _ => (name.into(), name.into()),
        };
        // external-tables feature 门内会改写 meta（注册后标记 localized）；门外构造后只读
        #[allow(unused_mut)]
        let mut meta = ForeignTableMeta {
            source_id: name.into(),
            source_table,
            pks_table,
            kind: Some(kind.clone()),
            localized: false,
            ..Default::default()
        };

        // 用 datafusion-table-providers 真正注册 catalog（插件可选）。
        //
        // 注意：cfg 门禁必须是 `datafusion-integration`（pks-db 自身的 feature），
        // 而非 `datafusion-table-providers`——后者是依赖名，不是 pks-db feature，
        // 原写法 `#[cfg(feature = "datafusion-table-providers")]` 永远为 false（死代码）。
        #[cfg(feature = "external-tables")]
        {
            use datafusion::common::TableReference;

            // 把 conn_str（scheme://user:pass@host:port/db）解析成各 provider 需要的参数 map。
            // PG/MySQL 连接池接受 HashMap<String, SecretString>，键名 host/user/pass/db/port。
            let provider: Option<Arc<dyn TableProvider>> = match &kind {
                ExternalSourceKind::Postgres {
                    conn_str, table, ..
                } => {
                    let params = parse_conn_str_params(conn_str);
                    match datafusion_table_providers::postgres::pool::PostgresConnectionPool::new(
                        params,
                    )
                    .await
                    {
                        Ok(pool) => {
                            let factory =
                                datafusion_table_providers::postgres::PostgresTableFactory::new(
                                    Arc::new(pool),
                                );
                            match factory
                                .table_provider(TableReference::bare(table.clone()))
                                .await
                            {
                                Ok(p) => Some(p),
                                Err(e) => {
                                    tracing::warn!(error = %e, table = %table, "PostgresTableFactory::table_provider failed");
                                    None
                                }
                            }
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "PostgresConnectionPool::new failed");
                            None
                        }
                    }
                }
                ExternalSourceKind::MySql {
                    conn_str, table, ..
                } => {
                    let params = parse_conn_str_params(conn_str);
                    match datafusion_table_providers::mysql::pool::MySQLConnectionPool::new(params)
                        .await
                    {
                        Ok(pool) => {
                            let factory = datafusion_table_providers::mysql::MySQLTableFactory::new(
                                Arc::new(pool),
                            );
                            match factory
                                .table_provider(TableReference::bare(table.clone()))
                                .await
                            {
                                Ok(p) => Some(p),
                                Err(e) => {
                                    tracing::warn!(error = %e, table = %table, "MySQLTableFactory::table_provider failed");
                                    None
                                }
                            }
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "MySQLConnectionPool::new failed");
                            None
                        }
                    }
                }
                ExternalSourceKind::Sqlite { path, table } => {
                    let factory =
                        datafusion_table_providers::sqlite::pool::SqliteConnectionPoolFactory::new(
                            path,
                            datafusion_table_providers::sql::db_connection_pool::Mode::File,
                            std::time::Duration::from_secs(5),
                        );
                    match factory.build().await {
                        Ok(pool) => {
                            let factory =
                                datafusion_table_providers::sqlite::SqliteTableFactory::new(
                                    Arc::new(pool),
                                );
                            match factory
                                .table_provider(TableReference::bare(table.clone()))
                                .await
                            {
                                Ok(p) => Some(p),
                                Err(e) => {
                                    tracing::warn!(error = %e, table = %table, "SqliteTableFactory::table_provider failed");
                                    None
                                }
                            }
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "SqliteConnectionPoolFactory::build failed");
                            None
                        }
                    }
                }
                ExternalSourceKind::Generic { conn_str, table } => {
                    // 通用 ODBC/JDBC 暂不直接支持，需走 PG/MySQL 兼容协议。
                    tracing::warn!(table = %table, conn = %conn_str, "generic external source unsupported, use postgres/mysql protocol");
                    None
                }
                _ => None,
            };

            if let Some(provider) = provider {
                // 已成功构建原生 provider（PG/MySQL/SQLite TableFactory）。
                // 包成 ForeignTableProvider 再注册，使后续本地化可 swap_to_local 切到 PKS 表。
                //
                // 注：此处不改 meta.localized——"catalog 可直连"≠"已本地化到 PKS"。
                // 路由层用 localized 标志决定是否走联邦查询路径，未本地化时仍走外部源查询。
                let ftp = Arc::new(ForeignTableProvider::new(provider, meta.clone()));
                self.ctx
                    .register_table(name, Arc::clone(&ftp) as Arc<dyn TableProvider>)?;
                self.foreign_providers.insert(name.to_string(), ftp);
            }
        }

        self.foreign_tables
            .insert(name.to_string(), Arc::new(RwLock::new(meta)));
        Ok(())
    }

    /// 推断外部表的 schema（通过 DataFusion 查询 LIMIT 0）。
    ///
    /// 用于 CopyEngine 自动建表时获取字段定义。
    pub async fn infer_external_schema(
        &self,
        external_table: &str,
    ) -> datafusion::common::Result<datafusion::arrow::datatypes::SchemaRef> {
        let sql = format!("SELECT * FROM {} LIMIT 0", external_table);
        let batches = self.sql(&sql).await?;
        if let Some(b) = batches.first() {
            return Ok(b.schema());
        }
        // R15e 修复：DF55 下 LIMIT 0 可能产出零个批次（而非 0 行批次）——
        // batches.first() 为 None 时旧实现恒返回空 schema，"获取字段定义"
        // 的函数用途完全落空。兜底：从 catalog 里注册的 provider 取 schema
        //（表已注册，schema 现成；全仓零生产调用方，修复无回归面）。
        if let Ok(provider) = self.session_context().table_provider(external_table).await {
            return Ok(provider.schema());
        }
        Ok(Arc::new(datafusion::arrow::datatypes::Schema::empty()))
    }
}
