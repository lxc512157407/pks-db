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
