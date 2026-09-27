//! 外部表生命周期（自 external.rs 1:1 下沉）：from_meta/unregister/update/test。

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
use super::external::LocalizationState;

impl PksSessionContext {
    /// 从 `ForeignTableMeta` 注册外部数据源到 DataFusion catalog。
    ///
    /// 根据 `kind` 自动选择注册方式：
    /// - `Csv/Parquet/Json/Arrow` → `register_external_file`
    /// - `Postgres/MySql/Sqlite` → 骨架注册（元数据记录 + catalog 占位）
    /// - `Generic` → 骨架注册
    ///
    /// 供 `/api/foreign/register` 端点调用。
    /// 复杂度来自外部源类型的逐类注册分支。
    #[allow(clippy::cognitive_complexity)]
    pub async fn register_from_meta(
        &self,
        meta: &ForeignTableMeta,
    ) -> datafusion::common::Result<()> {
        match &meta.kind {
            Some(ExternalSourceKind::Csv { path }) => {
                self.register_external_file(&meta.source_id, path, "csv")
                    .await?;
            }
            Some(ExternalSourceKind::Parquet { path }) => {
                self.register_external_file(&meta.source_id, path, "parquet")
                    .await?;
            }
            Some(ExternalSourceKind::Json { path }) => {
                self.register_external_file(&meta.source_id, path, "json")
                    .await?;
            }
            Some(ExternalSourceKind::Arrow { path }) => {
                self.register_external_file(&meta.source_id, path, "arrow")
                    .await?;
            }
            Some(ExternalSourceKind::Postgres {
                conn_str,
                schema,
                table,
            }) => {
                // 骨架：记录元数据，实际 catalog 注册依赖 datafusion-postgres crate
                self.register_external_db(
                    &meta.source_id,
                    ExternalSourceKind::Postgres {
                        conn_str: conn_str.clone(),
                        schema: schema.clone(),
                        table: table.clone(),
                    },
                )
                .await?;
            }
            Some(ExternalSourceKind::MySql {
                conn_str,
                schema,
                table,
            }) => {
                self.register_external_db(
                    &meta.source_id,
                    ExternalSourceKind::MySql {
                        conn_str: conn_str.clone(),
                        schema: schema.clone(),
                        table: table.clone(),
                    },
                )
                .await?;
            }
            Some(ExternalSourceKind::Sqlite { path, table }) => {
                self.register_external_db(
                    &meta.source_id,
                    ExternalSourceKind::Sqlite {
                        path: path.clone(),
                        table: table.clone(),
                    },
                )
                .await?;
            }
            Some(ExternalSourceKind::Generic { conn_str, table }) => {
                self.register_external_db(
                    &meta.source_id,
                    ExternalSourceKind::Generic {
                        conn_str: conn_str.clone(),
                        table: table.clone(),
                    },
                )
                .await?;
            }
            None => {
                // 无 kind 信息：尝试当作文件处理
                self.register_external_file(&meta.source_id, &meta.source_table, "csv")
                    .await?;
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

    /// 更新已注册外部数据源的配置（保留本地化状态）。
    ///
    /// 与注销重建的区别：保留 `source_id` + 本地化进度（`localized`/`rows_copied`/
    /// `row_count`/`last_query_at`/`last_copy_at`），仅替换连接配置。
    ///
    /// 流程：读旧 meta（取本地化字段）→ 注销 catalog 旧注册 → 用新 kind 重新注册 →
    /// 恢复本地化字段 → 更新内存 DashMap + 持久化。
    ///
    /// 供 `PUT /api/foreign/register` 端点调用。
    pub async fn update_external(
        &self,
        source_id: &str,
        new_kind: ExternalSourceKind,
    ) -> datafusion::common::Result<()> {
        // 1. 读取旧 meta，提取本地化状态（克隆出数据避免持有锁引用）
        let old_localization = self.get_foreign_table_meta(source_id).and_then(|h| {
            let guard = h.read().ok()?;
            Some(LocalizationState {
                localized: guard.localized,
                rows_copied: guard.rows_copied,
                row_count: guard.row_count,
                last_query_at: guard.last_query_at.clone(),
                last_copy_at: guard.last_copy_at.clone(),
            })
        });

        // 2. 注销旧的（从 catalog + DashMap 移除）
        let _ = self.unregister_external(source_id);

        // 3. 用新 kind 构造 meta 并注册
        let (source_table, pks_table) = match &new_kind {
            ExternalSourceKind::Postgres { table, .. }
            | ExternalSourceKind::MySql { table, .. }
            | ExternalSourceKind::Sqlite { table, .. }
            | ExternalSourceKind::Generic { table, .. } => (table.clone(), source_id.into()),
            _ => (source_id.into(), source_id.into()),
        };
        let mut meta = ForeignTableMeta {
            source_id: source_id.into(),
            source_table,
            pks_table,
            kind: Some(new_kind),
            localized: false,
            ..Default::default()
        };

        // 4. 恢复旧本地化状态（如果有）
        if let Some(loc) = old_localization {
            meta.localized = loc.localized;
            meta.rows_copied = loc.rows_copied;
            meta.row_count = loc.row_count;
            meta.last_query_at = loc.last_query_at;
            meta.last_copy_at = loc.last_copy_at;
        }

        // 5. 重新注册
        self.register_from_meta(&meta).await?;

        // 6. 更新内存 DashMap 中的 meta（register_from_meta 已插入，但本地化字段可能丢失）
        if let Some(handle) = self.get_foreign_table_meta(source_id)
            && let Ok(mut m) = handle.write() {
                m.localized = meta.localized;
                m.rows_copied = meta.rows_copied;
                m.row_count = meta.row_count;
                m.last_query_at = meta.last_query_at.clone();
                m.last_copy_at = meta.last_copy_at.clone();
            }

        Ok(())
    }

    /// 测试外部数据源连接是否可达（不持久化、不注册到 catalog）。
    ///
    /// 供 `POST /api/foreign/test` 端点调用。
    /// - 文件类型：检查文件是否存在且可读
    /// - DB 类型：尝试构建连接池（5s 超时），验证可达性
    ///
    /// 返回 `(ok, message)`：成功时 message 含连接信息，失败时含具体错误。
    pub async fn test_external_connection(&self, kind: &ExternalSourceKind) -> (bool, String) {
        match kind {
            ExternalSourceKind::Csv { path }
            | ExternalSourceKind::Parquet { path }
            | ExternalSourceKind::Json { path }
            | ExternalSourceKind::Arrow { path } => match std::fs::metadata(path) {
                Ok(m) => {
                    let size = m.len();
                    let type_name = match kind {
                        ExternalSourceKind::Csv { .. } => "CSV",
                        ExternalSourceKind::Parquet { .. } => "Parquet",
                        ExternalSourceKind::Json { .. } => "JSON",
                        _ => "Arrow",
                    };
                    (true, format!("{} file exists ({} bytes)", type_name, size))
                }
                Err(e) => (false, format!("file unreachable: {e}")),
            },
            ExternalSourceKind::Sqlite { path, .. } => match std::fs::metadata(path) {
                Ok(_) => (true, "SQLite file exists".to_string()),
                Err(e) => (false, format!("SQLite file unreachable: {e}")),
            },
            #[cfg(feature = "external-tables")]
            ExternalSourceKind::Postgres {
                conn_str, table, ..
            } => test_postgres_connection(conn_str, table).await,
            #[cfg(feature = "external-tables")]
            ExternalSourceKind::MySql {
                conn_str, table, ..
            } => test_mysql_connection(conn_str, table).await,
            #[cfg(feature = "external-tables")]
            ExternalSourceKind::Generic { conn_str, table } => (
                false,
                format!(
                    "Generic source type does not support connection testing yet; use PostgreSQL/MySQL protocol instead (conn_str={}, table={})",
                    conn_str, table
                ),
            ),
            // DF55 升级摘除 table-providers 后的兜底：外部 DB 连通性测试不可用
            #[cfg(not(feature = "external-tables"))]
            ExternalSourceKind::Postgres { conn_str, .. } => (
                false,
                format!(
                    "PostgreSQL connection testing requires the external-tables feature (conn_str={})",
                    conn_str
                ),
            ),
            #[cfg(not(feature = "external-tables"))]
            ExternalSourceKind::MySql { conn_str, .. } => (
                false,
                format!(
                    "MySQL connection testing requires the external-tables feature (conn_str={})",
                    conn_str
                ),
            ),
            #[cfg(not(feature = "external-tables"))]
            ExternalSourceKind::Generic { .. } => (
                false,
                "Generic source type does not support connection testing".to_string(),
            ),
            #[cfg(not(feature = "datafusion-integration"))]
            _ => (
                false,
                "DB connection testing requires the datafusion-integration feature".to_string(),
            ),
        }
    }
}
