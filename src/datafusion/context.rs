//! `PksSessionContext` — 封装 DataFusion `SessionContext`，把 PKS 表注册进去并执行 SQL。
//!
//! 只读复用 `PksDb` 的 `storage()` / `entity_graph()` 公开访问器，不改核心。
//! 调方拿到 `Vec<RecordBatch>`（Arrow 列存结果），可自行转换为 JSON 或其它格式。
//!
//! ## 外部数据源注册（plans/2.dashboard数据导入导出.md）
//!
//! 除 PKS 本地表外，还可注册外部数据源（CSV/Parquet/JSON 文件、PostgreSQL/MySQL 数据库）
//! 为 DataFusion catalog，让 SQL 能像查本地表一样查外部数据。详见：
//! - [`PksSessionContext::register_external_file`]
//! - [`PksSessionContext::register_external_db`]
//! - [`PksSessionContext::infer_external_schema`]

use crate::datafusion::foreign_provider::{ExternalSourceKind, ForeignTableMeta};
use crate::datafusion::pks_provider::PksTableProvider;
use crate::engine::PksDb;
use crate::entity::EntityDef;
use crate::storage::pks_backend::StorageBackend;
use datafusion::catalog::TableProvider;
use datafusion::prelude::SessionContext;
use std::sync::{Arc, RwLock};

#[cfg(feature = "sql-compat")]
use crate::sql_compat::functions::*;

/// PKS 的 DataFusion 会话上下文。
pub struct PksSessionContext {
    ctx: SessionContext,
    storage: Arc<dyn StorageBackend>,
    entity_graph: Arc<dashmap::DashMap<String, EntityDef>>,
    /// 外部表元数据注册表：DataFusion 注册名 → 元数据句柄。
    ///
    /// QueryRouter 通过此表判断哪些是外部表（用于路由决策和按需复制触发）。
    foreign_tables: Arc<dashmap::DashMap<String, Arc<RwLock<ForeignTableMeta>>>>,
}

impl PksSessionContext {
    /// 从 `PksDb` 构建：取只读 storage 引用 + entity 注册表。新建空 DataFusion 会话。
    ///
    /// **Phase 1-4**：自动从 `__foreign_tables` 系统表恢复外部表本地化进度。
    pub fn new(db: &PksDb) -> Self {
        let ctx = SessionContext::new();

        // 🎯 注册自定义 SQL 函数（仅在启用 sql-compat feature 时）
        #[cfg(feature = "sql-compat")]
        {
            Self::register_custom_functions(&ctx);
        }

        // 🎯 Phase 1-4：从 __foreign_tables 恢复外部表元数据
        let foreign_tables = Arc::new(dashmap::DashMap::new());
        match crate::datafusion::copy_engine::load_foreign_tables(db) {
            Ok(entries) => {
                for (name, meta) in entries {
                    tracing::debug!(
                        table = %name,
                        localized = meta.localized,
                        "从 __foreign_tables 恢复外部表元数据"
                    );
                    foreign_tables.insert(name, Arc::new(RwLock::new(meta)));
                }
            }
            // 首次启动时 __foreign_tables 表不存在 → 忽略
            Err(crate::error::PksError::TableNotFound(_)) => {}
            Err(e) => {
                tracing::warn!(error = %e, "加载 __foreign_tables 失败（忽略，使用空元数据）");
            }
        }

        Self {
            ctx,
            storage: db.storage(),
            entity_graph: db.entity_graph(),
            foreign_tables,
        }
    }

    /// 注册单张表（若已注册则跳过）。
    pub fn register_table(
        &self,
        table: &str,
        entity: Arc<EntityDef>,
    ) -> datafusion::common::Result<()> {
        if self.ctx.table_exist(table)? {
            return Ok(());
        }
        let provider = PksTableProvider::new(Arc::clone(&self.storage), table, entity);
        let _replaced = self.ctx.register_table(
            table.to_string(),
            Arc::new(provider) as Arc<dyn TableProvider>,
        )?;
        Ok(())
    }

    /// 注册 `entity_graph` 中全部表（已注册的跳过）。幂等，可反复调用。
    ///
    /// Phase 4 优化：先查 `table_exist` 再 clone，避免热路径（每次 `sql()` 都调用）上
    /// 对已注册表的冗余 clone。
    pub fn register_all(&self) -> datafusion::common::Result<()> {
        for entry in self.entity_graph.iter() {
            if self.ctx.table_exist(entry.key())? {
                continue;
            }
            let entity = Arc::new(entry.value().clone());
            let provider = PksTableProvider::new(Arc::clone(&self.storage), entry.key(), entity);
            let _replaced = self.ctx.register_table(
                entry.key().to_string(),
                Arc::new(provider) as Arc<dyn TableProvider>,
            )?;
        }
        Ok(())
    }

    /// 执行 SQL，返回 Arrow `RecordBatch` 列表。
    ///
    /// 自动确保所有已建表注册进 DataFusion 后再执行。复杂查询（JOIN/子查询/聚合）由
    /// DataFusion 执行引擎承担——这是 DSQP 路径做不到的能力。
    pub async fn sql(
        &self,
        sql: &str,
    ) -> datafusion::common::Result<Vec<datafusion::arrow::record_batch::RecordBatch>> {
        self.register_all()?;
        let df = self.ctx.sql(sql).await?;
        df.collect().await
    }

    /// 取内部 DataFusion `SessionContext`（仅用于文件读/注册临时表等高级用例）。
    pub fn session_context(&self) -> &SessionContext {
        &self.ctx
    }

    // ===== 外部数据源注册（plans/2.dashboard数据导入导出.md Phase 1-5）=====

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
            _ => {
                return Err(datafusion::common::DataFusionError::Configuration(
                    format!("Unsupported file format: {} (supported: csv, parquet, json)", format),
                ));
            }
        }

        // 记录外部表元数据
        let kind = match format.to_lowercase().as_str() {
            "csv" => ExternalSourceKind::Csv { path: file_path.into() },
            "parquet" => ExternalSourceKind::Parquet { path: file_path.into() },
            "json" | "ndjson" => ExternalSourceKind::Json { path: file_path.into() },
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
        self.foreign_tables
            .insert(name.to_string(), Arc::new(RwLock::new(meta)));
        Ok(())
    }

    /// 注册外部数据库表为 DataFusion 外部表。
    ///
    /// 启用 `datafusion-table-providers` feature 时，真正通过 PG/MySQL/SQLite TableProvider 连接；
    /// 否则只记录元数据（骨架模式，后续由别处补全 catalog 注册）。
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
        let mut meta = ForeignTableMeta {
            source_id: name.into(),
            source_table,
            pks_table,
            kind: Some(kind.clone()),
            localized: false,
            ..Default::default()
        };

        // 尝试用 datafusion-table-providers 真正注册 catalog（插件可选）。
        #[cfg(feature = "datafusion-table-providers")]
        {
            use datafusion_table_providers::{
                mysql::MySQLTableProvider, postgres::PostgresTableProvider, sqlite::SqliteTableProvider,
            };
            let provider: Option<Arc<dyn TableProvider>> = match &kind {
                ExternalSourceKind::Postgres {
                    conn_str,
                    schema,
                    table,
                } => {
                    let p = PostgresTableProvider::try_new(conn_str, schema, table).await?;
                    Some(p)
                }
                ExternalSourceKind::MySql {
                    conn_str,
                    schema,
                    table,
                } => {
                    let p = MySQLTableProvider::try_new(conn_str, schema, table).await?;
                    Some(p)
                }
                ExternalSourceKind::Sqlite { path, table } => {
                    let p = SqliteTableProvider::try_new(path, table).await?;
                    Some(p)
                }
                ExternalSourceKind::Generic { conn_str, table } => {
                    // 通用 ODBC/JDBC 暂不直接支持，需走 PG/MySQL 兼容协议。
                    tracing::warn!(table=%table, "Generic 外部源暂不支持直连，请改用 Postgres/MySql 协议接入");
                    None
                }
                _ => None,
            };

            if let Some(provider) = provider {
                self.ctx.register_table(name, provider)?;
                meta.localized = true; // 已注册 catalog，视为可直连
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
        if batches.is_empty() {
            return Ok(Arc::new(datafusion::arrow::datatypes::Schema::empty()));
        }
        Ok(batches[0].schema())
    }

    /// 列出所有已注册的外部表元数据。
    pub fn list_foreign_tables(&self) -> Vec<(String, ForeignTableMeta)> {
        self.foreign_tables
            .iter()
            .filter_map(|entry| {
                let meta = entry.value().read().ok()?.clone();
                Some((entry.key().clone(), meta))
            })
            .collect()
    }

    /// 获取指定外部表的元数据句柄（供 QueryRouter / CopyEngine 读写本地化进度）。
    pub fn get_foreign_table_meta(
        &self,
        name: &str,
    ) -> Option<Arc<RwLock<ForeignTableMeta>>> {
        self.foreign_tables.get(name).map(|e| Arc::clone(e.value()))
    }

    /// 判断指定表名是否为外部表（QueryRouter 路由决策用）。
    pub fn is_foreign_table(&self, name: &str) -> bool {
        self.foreign_tables.contains_key(name)
    }

    /// 从 `ForeignTableMeta` 注册外部数据源到 DataFusion catalog。
    ///
    /// 根据 `kind` 自动选择注册方式：
    /// - `Csv/Parquet/Json/Arrow` → `register_external_file`
    /// - `Postgres/MySql/Sqlite` → 骨架注册（元数据记录 + catalog 占位）
    /// - `Generic` → 骨架注册
    ///
    /// 供 `/api/foreign/register` 端点调用。
    pub async fn register_from_meta(
        &self,
        meta: &ForeignTableMeta,
    ) -> datafusion::common::Result<()> {
        match &meta.kind {
            Some(ExternalSourceKind::Csv { path }) => {
                self.register_external_file(&meta.source_id, path, "csv").await?;
            }
            Some(ExternalSourceKind::Parquet { path }) => {
                self.register_external_file(&meta.source_id, path, "parquet").await?;
            }
            Some(ExternalSourceKind::Json { path }) => {
                self.register_external_file(&meta.source_id, path, "json").await?;
            }
            Some(ExternalSourceKind::Arrow { path }) => {
                // Arrow IPC 暂走 parquet 注册（DataFusion 不支持 Arrow 直接注册）
                self.register_external_file(&meta.source_id, path, "parquet").await?;
            }
            Some(ExternalSourceKind::Postgres { conn_str, schema, table }) => {
                // 骨架：记录元数据，实际 catalog 注册依赖 datafusion-postgres crate
                self.register_external_db(&meta.source_id, ExternalSourceKind::Postgres {
                    conn_str: conn_str.clone(),
                    schema: schema.clone(),
                    table: table.clone(),
                }).await?;
            }
            Some(ExternalSourceKind::MySql { conn_str, schema, table }) => {
                self.register_external_db(&meta.source_id, ExternalSourceKind::MySql {
                    conn_str: conn_str.clone(),
                    schema: schema.clone(),
                    table: table.clone(),
                }).await?;
            }
            Some(ExternalSourceKind::Sqlite { path, table }) => {
                self.register_external_db(&meta.source_id, ExternalSourceKind::Sqlite {
                    path: path.clone(),
                    table: table.clone(),
                }).await?;
            }
            Some(ExternalSourceKind::Generic { conn_str, table }) => {
                self.register_external_db(&meta.source_id, ExternalSourceKind::Generic {
                    conn_str: conn_str.clone(),
                    table: table.clone(),
                }).await?;
            }
            None => {
                // 无 kind 信息：尝试当作文件处理
                self.register_external_file(&meta.source_id, &meta.source_table, "csv").await?;
            }
        }
        Ok(())
    }

    /// 注销外部数据源（从 DataFusion catalog + 内存元数据表移除）。
    ///
    /// 供 `/api/foreign/unregister` 端点调用。
    pub fn unregister_external(&self, name: &str) -> datafusion::common::Result<()> {
        self.ctx.deregister_table(name)?;
        self.foreign_tables.remove(name);
        Ok(())
    }

    /// 测试辅助：直接用 MemTable 注册一个外部表（跳过文件/数据库连接器）。
    ///
    /// 供 QueryRouter / CopyEngine 单元测试构造外部数据源用。
    /// 生产代码用 [`register_external_file`](Self::register_external_file) /
    /// [`register_external_db`](Self::register_external_db)。
    #[cfg(test)]
    pub fn register_mem_external_table(
        &self,
        name: &str,
        provider: Arc<dyn TableProvider>,
        localized: bool,
    ) -> datafusion::common::Result<()> {
        self.ctx
            .register_table(name.to_string(), provider)?;
        let meta = ForeignTableMeta {
            source_id: name.into(),
            source_table: format!("mem://{}", name),
            pks_table: name.into(),
            localized,
            ..Default::default()
        };
        self.foreign_tables
            .insert(name.to_string(), Arc::new(RwLock::new(meta)));
        Ok(())
    }

    /// 🎯 注册自定义 SQL 函数（新类型系统支持）
    #[cfg(feature = "sql-compat")]
    fn register_custom_functions(ctx: &SessionContext) {
        use datafusion::logical_expr::ScalarUDF;

        // 注册日期函数
        ctx.register_udf(create_now_udf().expect("now_udf"));
        ctx.register_udf(create_current_date_udf().expect("current_date_udf"));
        ctx.register_udf(create_date_add_udf().expect("date_add_udf"));
        ctx.register_udf(create_date_sub_udf().expect("date_sub_udf"));
        ctx.register_udf(create_date_format_udf().expect("date_format_udf"));

        // 注册 Decimal 数学函数
        ctx.register_udf(create_decimal_add_udf().expect("decimal_add_udf"));
        ctx.register_udf(create_decimal_sub_udf().expect("decimal_sub_udf"));
        ctx.register_udf(create_decimal_mul_udf().expect("decimal_mul_udf"));
        ctx.register_udf(create_decimal_div_udf().expect("decimal_div_udf"));

        // 注册 Array/Enum/UUID 函数
        ctx.register_udf(create_array_length_udf().expect("array_length_udf"));
        ctx.register_udf(create_array_get_udf().expect("array_get_udf"));
        ctx.register_udf(create_array_contains_udf().expect("array_contains_udf"));
        ctx.register_udf(create_is_valid_enum_udf().expect("is_valid_enum_udf"));
        ctx.register_udf(create_generate_uuid_udf().expect("generate_uuid_udf"));
    }
}
