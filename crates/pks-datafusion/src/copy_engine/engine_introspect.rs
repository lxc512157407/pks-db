use super::*;
impl<'a> CopyEngine<'a> {
    /// 检查 PKS 表是否存在。
    pub(crate) fn table_exists(
        &self,
        storage: &dyn StorageBackend,
        table: &str,
    ) -> crate::error::PksResult<bool> {
        // 通过 scan 尝试读取（若表不存在会报错）。
        // 存储层表缺失有多形态：TableNotFound / bitcask "namespace not found" /
        // PaxBackend do_scan "table X not found"——统一交给 is_table_missing 判定，
        // 否则 Overwrite/Append 建表分支会被第三形态错误直接打断（copy 中途失败）。
        match storage.scan(table) {
            Ok(_) => Ok(true),
            Err(e) if crate::datafusion::mapping_engine::is_table_missing(&e) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// 查询外部表满足 condition 的源行数（用于填充 `CopyStats.rows_in_source`）。
    ///
    /// 执行 `SELECT COUNT(*) FROM <external_table> WHERE <condition>`，从第一个
    /// 非空 batch 的首列（Int64）读取计数值。COUNT 查询失败时静默返回 None，
    /// 调用方回退到流式累计行数，不阻塞主复制流程。
    pub(crate) async fn count_source_rows(&self, external_table: &str, condition: &str) -> Option<i64> {
        use datafusion::arrow::array::Int64Array;

        // condition 需先通过 validate_condition（与主复制流程一致），失败时静默回退 None
        validate_condition(condition).ok()?;

        // condition 可能含子查询/特殊字符，用括号包裹保证 SQL 合法
        let sql = format!(
            "SELECT COUNT(*) AS cnt FROM {} WHERE ({})",
            quote_ident(external_table),
            condition
        );
        let batches = self.session.sql(&sql).await.ok()?;
        for batch in &batches {
            if batch.num_rows() == 0 {
                continue;
            }
            // COUNT(*) 在 DataFusion 中返回 Int64 列
            use datafusion::arrow::array::Array;
            let col = batch.column(0);
            if let Some(arr) = col.as_any().downcast_ref::<Int64Array>()
                && !arr.is_empty() {
                    return Some(arr.value(0));
                }
            // 某些外部源可能返回 Int32/UInt64；尝试数值字符串解析兜底
            if let Some(s) = col
                .as_any()
                .downcast_ref::<datafusion::arrow::array::StringArray>()
                && s.len() > 0 {
                    return s.value(0).parse::<i64>().ok();
                }
        }
        None
    }

    /// 从外部表推断 EntityDef（用于自动建表）。
    pub(crate) async fn infer_entity_from_external(
        &self,
        external_table: &str,
        pks_table: &str,
    ) -> crate::error::PksResult<EntityDef> {
        // 通过 DataFusion 查询外部表，取前 0 行获取 schema
        let sql = format!("SELECT * FROM {} LIMIT 0", quote_ident(external_table));
        let batches = self.session.sql(&sql).await.map_err(crate::error::PksError::DataFusion)?;
        if batches.is_empty() {
            // LIMIT 0 在部分路径（如 collect 空 batch 被过滤）返回空——不能就此
            // 放弃推断：空 EntityDef 建表 = 零字段表，后续 insert_row 按字段名
            // 映射会把所有列丢掉，写入全空行（scan 出 3 行 key 在但 values=[]）。
            // 回退 LIMIT 1 取 schema（列定义在 batch 上，与行数无关）。
            let sql1 = format!("SELECT * FROM {} LIMIT 1", quote_ident(external_table));
            let batches1 = self
                .session
                .sql(&sql1)
                .await
                .map_err(crate::error::PksError::DataFusion)?;
            if batches1.is_empty() {
                // 真空表/不可读 → 空 schema（后续可用 DDL 调整）
                return Ok(EntityDef {
                    table_name: pks_table.into(),
                    ..Default::default()
                });
            }
            let schema = match batches1.first() {
                Some(b) => b.schema(),
                // 真空表/不可读 → 空 schema（后续可用 DDL 调整）
                None => {
                    return Ok(EntityDef {
                        table_name: pks_table.into(),
                        ..Default::default()
                    })
                }
            };
            return Ok(arrow_conv::arrow_schema_to_entity(&schema, pks_table));
        }
        let schema = match batches.first() {
            Some(b) => b.schema(),
            None => {
                return Ok(EntityDef {
                    table_name: pks_table.into(),
                    ..Default::default()
                })
            }
        };
        Ok(arrow_conv::arrow_schema_to_entity(&schema, pks_table))
    }

    /// 路径A 快捷方法：全量复制外部表到 PKS（condition = "1=1"）。
    pub async fn copy_all(
        &self,
        external_table: &str,
        pks_table: &str,
        mode: WriteMode,
    ) -> crate::error::PksResult<CopyStats> {
        self.copy(external_table, pks_table, "1=1", mode).await
    }

    /// 路径B 快捷方法：按条件复制外部表到 PKS（联邦查询按需触发）。
    pub async fn copy_where(
        &self,
        external_table: &str,
        pks_table: &str,
        condition: &str,
    ) -> crate::error::PksResult<CopyStats> {
        self.copy(external_table, pks_table, condition, WriteMode::Upsert)
            .await
    }
}
