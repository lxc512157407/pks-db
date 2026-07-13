//! `PksSessionContext` — 封装 DataFusion `SessionContext`，把 PKS 表注册进去并执行 SQL。
//!
//! 只读复用 `PksDb` 的 `storage()` / `entity_graph()` 公开访问器，不改核心。
//! 调用方拿到 `Vec<RecordBatch>`（Arrow 列存结果），可自行转换为 JSON 或其它格式。

use crate::datafusion::pks_provider::PksTableProvider;
use crate::engine::PksDb;
use crate::entity::EntityDef;
use crate::storage::pks_backend::StorageBackend;
use datafusion::catalog::TableProvider;
use datafusion::prelude::SessionContext;
use std::sync::Arc;

#[cfg(feature = "sql-compat")]
use crate::sql_compat::functions::*;

/// PKS 的 DataFusion 会话上下文。
pub struct PksSessionContext {
    ctx: SessionContext,
    storage: Arc<dyn StorageBackend>,
    entity_graph: Arc<dashmap::DashMap<String, EntityDef>>,
}

impl PksSessionContext {
    /// 从 `PksDb` 构建：取只读 storage 引用 + entity 注册表。新建空 DataFusion 会话。
    pub fn new(db: &PksDb) -> Self {
        let ctx = SessionContext::new();

        // 🎯 注册自定义 SQL 函数（仅在启用 sql-compat feature 时）
        #[cfg(feature = "sql-compat")]
        {
            Self::register_custom_functions(&ctx);
        }

        Self {
            ctx,
            storage: db.storage(),
            entity_graph: db.entity_graph(),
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

    /// 🎯 注册自定义 SQL 函数（新类型系统支持）
    #[cfg(feature = "sql-compat")]
    fn register_custom_functions(ctx: &SessionContext) {
        // 🎯 暂时跳过自定义函数注册，待 UDF API 确认后再实现
        // 当前版本先让基础功能编译通过，函数注册将在后续完善
        // TODO: 实现 DataFusion UDF 注册（需确认正确的 API 调用方式）
    }
}
