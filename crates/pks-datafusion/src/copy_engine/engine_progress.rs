use super::*;
impl<'a> CopyEngine<'a> {
    /// 写入一批数据，整批失败时降级为逐行写入以隔离错误行。
    /// 返回 (成功行数, 因错误跳过的行数)。
    pub(crate) fn write_batch_isolating_errors(
        storage: &dyn crate::storage::pks_backend::StorageBackend,
        pks_table: &str,
        rows: &[(i64, HashMap<String, serde_json::Value>)],
        mode: WriteMode,
    ) -> crate::error::PksResult<(i64, i64)> {
        // R21：copy 批次写入 failpoint——注入"批次写入失败"模拟复制中途断。
        // 错误经主循环 `?` 上抛中断 copy（已提交批次各自独立 insert_many，不回滚）。
        // failpoints 门下编译；测试 fail::cfg("copy_batch_write", "return") 激活。
        #[cfg(feature = "failpoints")]
        if let Some(err) = fail::eval("copy_batch_write", |_task| {
            crate::error::PksError::StorageError(
                "failpoint: copy_batch_write interrupted".to_string(),
            )
        }) {
            return Err(err);
        }
        // 先尝试整批写入（快路径）
        match mode {
            WriteMode::Append | WriteMode::Overwrite => {
                match storage.insert_many(pks_table, rows) {
                    Ok(()) => return Ok((rows.len() as i64, 0)),
                    Err(batch_err) => {
                        tracing::warn!(
                            table = pks_table,
                            error = %batch_err,
                            batch_size = rows.len(),
                            "batch write failed, falling back to row-by-row writes to isolate bad rows"
                        );
                    }
                }
            }
            WriteMode::Upsert => match storage.insert_many_with_txn(pks_table, rows, None) {
                Ok(()) => return Ok((rows.len() as i64, 0)),
                Err(batch_err) => {
                    tracing::warn!(
                        table = pks_table,
                        error = %batch_err,
                        batch_size = rows.len(),
                        "batch upsert failed, falling back to row-by-row writes to isolate bad rows"
                    );
                }
            },
        }

        // 降级：逐行写入，失败的行计入 skipped
        let mut ok = 0i64;
        let mut fail = 0i64;
        for (key, vals) in rows {
            let one = (*key, vals.clone());
            let one_slice = std::slice::from_ref(&one);
            let res = match mode {
                WriteMode::Append | WriteMode::Overwrite => {
                    storage.insert_many(pks_table, one_slice)
                }
                WriteMode::Upsert => storage.insert_many_with_txn(pks_table, one_slice, None),
            };
            match res {
                Ok(()) => ok += 1,
                Err(e) => {
                    fail += 1;
                    if fail <= 10 {
                        // 仅前 10 行打印详细错误，避免日志爆炸
                        tracing::warn!(
                            table = pks_table,
                            row_key = key,
                            error = %e,
                            "skipping rows with type conversion errors"
                        );
                    }
                }
            }
        }
        Ok((ok, fail))
    }

    /// 统一复制入口（带进度回调）——路径A（全量）和路径B（按需）共用。
    ///
    /// # 参数
    ///
    /// - `external_table`：外部表全名（DataFusion 注册的表名，如 `pg_orders_db.public.orders`）。
    /// - `pks_table`：目标 PKS 表名（不存在则自动创建）。
    /// - `condition`：WHERE 条件——唯一变量。
    ///   - 路径A：`"1=1"`（全量）
    ///   - 路径B：`"order_date >= '2024-01-01'"`（按需）
    /// - `mode`：写入模式（Append/Overwrite/Upsert）。
    /// - `on_progress`：进度回调，参数为累计已写入行数。每批写入后调用一次。
    ///   可传 `&|_| {}` 忽略进度。
    ///
    /// # 流程
    ///
    /// 1. 如果 PKS 表不存在 → 推断外部表 schema → 自动建表。
    /// 2. 执行 `SELECT * FROM external_table WHERE {condition}` 获取数据。
    /// 3. 把 Arrow RecordBatch 转为 PKS Row 格式。
    /// 4. 分批写入 PKS（每批 10000 行，防 OOM），每批后回调进度。
    /// 5. 更新本地化进度表。
    ///
    /// 复杂度来自分批写入 + 进度回调 + 错误传播的串行步骤。
    #[allow(clippy::cognitive_complexity)]
    pub async fn copy_with_progress(
        &self,
        external_table: &str,
        pks_table: &str,
        condition: &str,
        mode: WriteMode,
        on_progress: &(dyn Fn(i64) + Send + Sync),
    ) -> crate::error::PksResult<CopyStats> {
        let start = std::time::Instant::now();

        // 安全修复（Bug 3）：COPY FROM 必须获取表写锁，否则与并发 SELECT 产生脏读/半写。
        // 原实现直接调 storage.insert_many，完全绕过 executor 层表锁，
        // 导致批量导入期间的读请求会看到写了一半的损坏页。
        let _write_guard = self
            .db
            .executor
            .acquire_write_lock(pks_table, None)?;

        // 1. 推断外部表 schema（无论目标表是否存在，都需要 entity 用于建表/重建）
        let entity = self
            .infer_entity_from_external(external_table, pks_table)
            .await?;

        // 2. 根据写入模式处理目标表
        let storage = self.db.storage();
        let table_exists = self.table_exists(storage.as_ref(), pks_table)?;
        match mode {
            WriteMode::Overwrite => {
                // 覆盖模式：先 drop 再 create（保证 schema 与外部源对齐）
                if table_exists {
                    storage.drop_table(pks_table)?;
                }
                self.db.create_table(entity.clone())?;
            }
            WriteMode::Append | WriteMode::Upsert => {
                if !table_exists {
                    self.db.create_table(entity.clone())?;
                }
            }
        }

        // 2b. 校验 condition 防 SQL 注入（与 copy_cancellable:305 对齐）
        validate_condition(condition)?;

        // 3. 执行 SELECT 获取外部数据（A2 真流式）
        let sql = format!(
            "SELECT * FROM {} WHERE {}",
            quote_col(external_table),
            condition
        );

        // 3a. 查询源行数（填充 rows_in_source，供前端"源行数"统计卡展示）。
        // COUNT 失败时静默回退到流式累计行数（total_rows），不阻塞复制。
        let source_row_count = self
            .count_source_rows(external_table, condition)
            .await
            .unwrap_or(0);

        use futures::StreamExt as _;
        let mut stream = self
            .session
            .sql_dataframe(&sql)
            .await
            .map_err(crate::error::PksError::DataFusion)?
            .execute_stream()
            .await
            .map_err(crate::error::PksError::DataFusion)?;

        // 4. 转换 + 分批写入（防 OOM）
        let batch_size = self.batch_size.max(1);
        let mut total_rows = 0i64;
        let mut total_skipped = 0i64;
        // 追踪本次写入的自增主键区间，用于精确回滚。
        let mut key_range_min: Option<i64> = None;
        let mut key_range_max: Option<i64> = None;

        // 行级缓冲：累积到 batch_size 行后 flush 一次。
        let mut buffer: Vec<RecordBatch> = Vec::new();
        let mut buffer_rows: usize = 0;

        loop {
            while buffer_rows < batch_size {
                match stream.next().await {
                    Some(Ok(batch)) => {
                        buffer_rows += batch.num_rows();
                        buffer.push(batch);
                    }
                    Some(Err(e)) => {
                        return Err(crate::error::PksError::DataFusion(e));
                    }
                    None => break,
                }
            }
            if buffer.is_empty() {
                break;
            }
            let chunk_batches = std::mem::take(&mut buffer);
            buffer_rows = 0;

            let rows_map = record_batches_to_rows_map(&chunk_batches);
            if rows_map.is_empty() {
                continue;
            }

            // 生成自增主键（PKS insert_many 需要 (key, values)）
            let rows_with_keys: Vec<(i64, HashMap<String, serde_json::Value>)> = rows_map
                .into_iter()
                .enumerate()
                .map(|(i, vals)| (-(i as i64 + total_rows + 1), vals)) // 负数主键避免冲突
                .collect();

            // 写入：整批失败时降级为逐行写入，隔离错误行
            let (ok, fail) = Self::write_batch_isolating_errors(
                storage.as_ref(),
                pks_table,
                &rows_with_keys,
                mode,
            )?;
            // 更新 key 区间
            if ok > 0 {
                // 批内 min/max 显式提取——rows_with_keys 的负键是【降序】生成
                // （i 越大越负），first 是最不负、last 是最负；原实现把 first 存
                // min 槽、last 存 max 槽，单批时区间端序颠倒（[-1,-3] 空区间），
                // 按区间回滚会漏删本批数据（2026-09-17 R2 测试抓出）。
                let keys_iter = rows_with_keys.iter().map(|(k, _)| *k);
                if let Some(batch_min) = keys_iter.clone().min() {
                    key_range_min = Some(key_range_min.map_or(batch_min, |m| m.min(batch_min)));
                }
                if let Some(batch_max) = keys_iter.max() {
                    key_range_max = Some(key_range_max.map_or(batch_max, |m| m.max(batch_max)));
                }
            }
            total_rows += ok;
            total_skipped += fail;
            // 进度回调：上报累计已写入行数
            on_progress(total_rows);
        }

        // 5. 更新本地化进度（__foreign_tables 系统表 + 内存 DashMap）
        let is_full_copy =
            condition.trim() == "1=1" || condition.trim().eq_ignore_ascii_case("true");
        let now = chrono::Utc::now().to_rfc3339();
        // 保留 router 之前可能写入的 last_query_at（避免复制时把它清空）。
        let existing_last_query = self
            .session
            .get_foreign_table_meta(pks_table)
            .and_then(|h| h.read().ok().map(|m| m.last_query_at.clone()))
            .flatten();
        let meta = ForeignTableMeta {
            source_id: pks_table.into(),
            source_table: external_table.into(),
            pks_table: pks_table.into(),
            kind: None,
            localized: is_full_copy,
            rows_copied: total_rows,
            row_count: if is_full_copy { total_rows } else { 0 },
            last_query_at: existing_last_query,
            last_copy_at: Some(now.clone()),
        };

        // 5a. 持久化到 __foreign_tables 系统表（失败不阻塞复制结果）
        if let Err(e) = persist_foreign_table_meta(self.db, &meta) {
            tracing::warn!(error = %e, table = %pks_table, "failed to persist foreign table meta, copy result unaffected");
        }

        // 5b. 同步更新内存中的 ForeignTableMeta DashMap
        if let Some(handle) = self.session.get_foreign_table_meta(pks_table)
            && let Ok(mut m) = handle.write() {
                m.localized = is_full_copy;
                m.rows_copied = total_rows;
                if is_full_copy {
                    m.row_count = total_rows;
                }
                m.last_copy_at = Some(now);
            }

        let elapsed = start.elapsed().as_secs_f64();
        Ok(CopyStats {
            rows_copied: total_rows,
            // 源行数：优先用 COUNT(*) 结果；COUNT 失败或为 0 时回退到流式累计行数
            rows_in_source: if source_row_count > 0 {
                source_row_count
            } else {
                total_rows
            },
            rows_skipped: total_skipped,
            elapsed_secs: elapsed,
            key_range_min,
            key_range_max,
        })
    }
}
