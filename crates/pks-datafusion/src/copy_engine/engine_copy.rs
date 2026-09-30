use super::*;
impl<'a> CopyEngine<'a> {
    /// 统一复制入口——路径A（全量）和路径B（按需）共用。
    ///
    /// 等价于 `copy_with_progress(..., &|_| {})`（无进度回调）。
    pub async fn copy(
        &self,
        external_table: &str,
        pks_table: &str,
        condition: &str,
        mode: WriteMode,
    ) -> crate::error::PksResult<CopyStats> {
        self.copy_with_progress(external_table, pks_table, condition, mode, &|_| {})
            .await
    }

    /// 可取消 + 可断点续传的复制入口（§5 暂停/取消 + §8 断点续传）。
    ///
    /// 在 `copy_with_progress` 基础上增加：
    /// - `should_cancel`：每批写入前检查，返回 true 则立即中止（返回当前已复制的 CopyStats）。
    ///   调方（MigrationExecutor）据此响应用户的暂停/取消请求。
    /// - `start_offset`：从第 N 行之后开始复制（跳过已写入的行），实现断点续传。
    ///   断点续传场景下 condition 应与首次执行一致（如 "1=1"），确保行序可复现。
    /// - `mappings`：字段映射规则（空 = 直通）。非空时在写入前按规则转换列名/类型，
    ///   使目标 PKS 表结构由映射决定，而非源表 schema。
    ///
    /// # 中止语义
    ///
    /// 中止时返回的 `CopyStats.rows_copied` 是**本次调用**写入的行数（不含 start_offset）。
    /// 调方应将 `start_offset + rows_copied` 作为新的 `last_offset` 持久化，
    /// 下次恢复时传入即可跳过已写部分。
    /// 复杂度来自可取消拷贝的状态机（进度/取消/断点续传）。
    #[allow(clippy::cognitive_complexity, clippy::too_many_arguments)] // 9 参含断点续传/进度/取消回调的完整契约
    pub async fn copy_cancellable(
        &self,
        external_table: &str,
        pks_table: &str,
        condition: &str,
        mode: WriteMode,
        start_offset: i64,
        mappings: &[crate::datafusion::mapping_engine::FieldMapping],
        on_progress: &(dyn Fn(i64) + Send + Sync),
        should_cancel: &(dyn Fn() -> bool + Send + Sync),
    ) -> crate::error::PksResult<CopyStats> {
        let start = std::time::Instant::now();

        let _write_guard = self
            .db
            .executor
            .acquire_write_lock(pks_table, None)?;

        // 1. 推断 schema + 建表（仅首次/Overwrite 时需要；断点续传时表已存在）
        // C2：有字段映射时，目标表结构由映射规则决定（目标列名 + 目标类型），
        // 而非源表 schema。否则按源表 schema 建表（直通）。
        let entity = if mappings.is_empty() {
            self.infer_entity_from_external(external_table, pks_table)
                .await?
        } else {
            build_entity_from_mappings(pks_table, mappings)
        };
        let storage = self.db.storage();
        let table_exists = self.table_exists(storage.as_ref(), pks_table)?;
        if start_offset == 0 {
            match mode {
                WriteMode::Overwrite => {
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
        }
        // start_offset > 0：断点续传，表已存在，不重建

        // 2. 校验 condition 防 SQL 注入
        validate_condition(condition)?;

        // 3. 执行 SELECT —— 注入 ORDER BY 保证行序确定性（A4 续传正确性）。
        //
        // 断点续传靠 `start_offset` 按位置跳过已写行；若 SELECT 无 ORDER BY，源端
        // 可能以任意顺序返回行，恢复时跳过的就不是同一批行 → 漏写/重写。
        // 关键：ORDER BY 必须在**首次执行**与**续传**中都存在——否则首次（无序）崩溃后，
        // 续传（有序）的行序与首次不同，位置跳过反而错位。故无条件注入。
        // 列序取自推断的源 schema（`entity.fields` 严格映射源列），对全部列做元组排序，
        // 构成全序，跨次执行稳定可复现。
        let order_clause = if entity.fields.is_empty() {
            String::new()
        } else {
            let cols = entity
                .fields
                .iter()
                .map(|f| quote_col(&f.name))
                .collect::<Vec<_>>()
                .join(", ");
            format!(" ORDER BY {}", cols)
        };
        // 🟠-1 修复（mcp/admin 审计）：external_table 必须引号包裹，防止 SQL 注入
        // （copy_with_progress 同方法已正确使用 quote_col，此处对齐）。
        let sql = format!(
            "SELECT * FROM {} WHERE {}{}",
            quote_col(external_table),
            condition,
            order_clause
        );

        // 2a. 查询源行数（填充 rows_in_source）。断点续传场景下源行数仍是全量计数。
        // COUNT 失败时静默回退到 0，前端显示"-"。
        let source_row_count = self
            .count_source_rows(external_table, condition)
            .await
            .unwrap_or(0);

        // A2 真流式：用 SendableRecordBatchStream 逐批消费，避免一次性把全量数据
        // 物化进内存。内存峰值从「全量行数」降到「batch_size 行」级别。
        use futures::StreamExt as _;
        let mut stream = self
            .session
            .sql_dataframe(&sql)
            .await
            .map_err(crate::error::PksError::DataFusion)?
            .execute_stream()
            .await
            .map_err(crate::error::PksError::DataFusion)?;

        // C2 字段映射：预构建目标 Schema（流式逐批复用，避免每批重复推导）。
        // 空映射 = 直通（无转换开销）。build_target_schema 已返回 Arc<Schema>。
        let target_schema: Option<Arc<datafusion::arrow::datatypes::Schema>> =
            if mappings.is_empty() {
                None
            } else {
                Some(crate::datafusion::mapping_engine::build_target_schema(
                    mappings,
                ))
            };

        // 3. 流式分批写入 + 每批检查取消 + 跳过 start_offset
        let batch_size = self.batch_size.max(1);
        let mut skipped = 0i64; // 本次跳过的行数（断点续传已写部分）
        let mut written = 0i64; // 本次实际写入的行数
        let mut skipped_errors = 0i64; // 本次因类型转换错误跳过的行数
        // 追踪本次写入的自增主键区间，用于精确回滚（rollback_version 按 key 逐行删除）。
        let mut key_range_min: Option<i64> = None; // 最负值（如 -500）
        let mut key_range_max: Option<i64> = None; // 最接近 0 的值（如 -1）

        // 行级缓冲：累积到 batch_size 行后 flush 一次，保留写入批量化。
        let mut buffer: Vec<RecordBatch> = Vec::new();
        let mut buffer_rows: usize = 0;

        loop {
            // 填充缓冲至 batch_size 行（或流耗尽）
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
                break; // 流耗尽且缓冲为空 → 结束
            }

            // C2 字段映射：转换列名/类型（空映射直通，零拷贝 move）
            let chunk_batches: Vec<RecordBatch> = if let Some(ref schema) = target_schema {
                let mapped = crate::datafusion::mapping_engine::apply_mapping_with_defaults(
                    &buffer,
                    mappings,
                    schema.clone(),
                )?;
                buffer.clear();
                mapped
            } else {
                std::mem::take(&mut buffer)
            };
            buffer_rows = 0;

            // 每批前检查是否应取消
            if should_cancel() {
                tracing::info!(
                    pks_table,
                    written,
                    skipped,
                    skipped_errors,
                    "copy cancelled (user paused/cancelled), returning current progress"
                );
                return Ok(CopyStats {
                    rows_copied: written,
                    rows_in_source: 0,
                    rows_skipped: skipped_errors,
                    elapsed_secs: start.elapsed().as_secs_f64(),
                    key_range_min,
                    key_range_max,
                });
            }

            let rows_map = record_batches_to_rows_map(&chunk_batches);
            if rows_map.is_empty() {
                continue;
            }

            // 断点续传：跳过已写部分
            let chunk_len = rows_map.len() as i64;
            if skipped + chunk_len <= start_offset {
                skipped += chunk_len;
                continue;
            }

            // 部分跳过（首批断点续传时可能落在批次中间）
            let skip_in_chunk = if skipped < start_offset {
                start_offset - skipped
            } else {
                0
            } as usize;
            let rows_to_write: Vec<_> = rows_map.into_iter().skip(skip_in_chunk).collect();
            skipped += chunk_len;

            if rows_to_write.is_empty() {
                continue;
            }

            // 生成自增主键（基于全局位置，断点续传也能保持唯一）
            let mut rows_with_keys: Vec<(i64, HashMap<String, serde_json::Value>)> = rows_to_write
                .into_iter()
                .enumerate()
                .map(|(i, vals)| (-(i as i64 + skipped + written + 1), vals))
                .collect();

            // §十 数据加密：写入前对每行 String 值做 SM4-CBC 加密
            #[cfg(feature = "crypto-gm")]
            if self.enable_encryption {
                encrypt_rows(&mut rows_with_keys);
            }

            // §十 校验和：写入前计算本批 CRC32（用于写入后验证完整性）
            let batch_crc = if self.enable_checksum {
                Some(compute_batch_crc(&rows_with_keys))
            } else {
                None
            };

            // 写入：整批失败时降级为逐行写入，隔离类型转换错误行（计入 rows_skipped）
            let (ok, fail) = Self::write_batch_isolating_errors(
                storage.as_ref(),
                pks_table,
                &rows_with_keys,
                mode,
            )?;
            // 更新本次写入的 key 区间（rows_with_keys 已按 key 升序排列：最负在前）。
            // 用于精确回滚——只删本次写入的 key，不影响其它版本数据。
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
            written += ok;
            skipped_errors += fail;
            on_progress(start_offset + written + skipped_errors); // 上报全局累计已处理行数

            // §十 校验和日志（验证写入完整性）
            if let Some(crc) = batch_crc {
                tracing::debug!(
                    pks_table,
                    batch_ok = ok,
                    batch_fail = fail,
                    crc32 = crc,
                    "batch checksum recorded"
                );
            }
        }

        // 4. 更新本地化进度（仅全量复制完成时）
        let is_full_copy =
            condition.trim() == "1=1" || condition.trim().eq_ignore_ascii_case("true");
        if is_full_copy {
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
                rows_copied: start_offset + written,
                row_count: start_offset + written,
                last_query_at: existing_last_query,
                last_copy_at: Some(now.clone()),
            };
            if let Err(e) = persist_foreign_table_meta(self.db, &meta) {
                tracing::warn!(error = %e, table = %pks_table, "failed to persist foreign table meta");
            }
            if let Some(handle) = self.session.get_foreign_table_meta(pks_table)
                && let Ok(mut m) = handle.write() {
                    m.localized = is_full_copy;
                    m.rows_copied = start_offset + written;
                    m.row_count = start_offset + written;
                    m.last_copy_at = Some(now);
                }
        }

        Ok(CopyStats {
            rows_copied: written,
            rows_in_source: source_row_count,
            rows_skipped: skipped_errors,
            elapsed_secs: start.elapsed().as_secs_f64(),
            key_range_min,
            key_range_max,
        })
    }
}
