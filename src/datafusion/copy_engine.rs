//! `CopyEngine` — 统一复制引擎（路径A：一次性迁移 + 路径B：联邦查询按需复制共用）。
//!
//! ## 核心设计（plans/2.dashboard数据导入导出.md）
//!
//! 两条路径共享同一个 `CopyEngine.copy()`，区别只在 WHERE 条件：
//! - **路径A（一次性迁移）**：condition = "1=1"（全量复制）
//! - **路径B（联邦查询按需）**：condition = "<用户查询条件>"（按需复制）
//!
//! ## 复制流程
//!
//! ```text
//! ExternalTableProvider (DataFusion scan)
//!         │
//!         ▼
//! RecordBatch（Arrow 列存）
//!         │
//!         ▼
//! RecordBatch → Vec<Row>（arrow_conv）
//!         │
//!         ▼
//! StorageBackend::insert_many()（PKS 写入）
//!         │
//!         ▼
//! ForeignTableMeta.rows_copied += N
//! ```
//!
//! ## 对外 API
//!
//! ```
//! let engine = CopyEngine::new(pks_db, session_ctx);
//!
//! // 路径A：全量复制
//! engine.copy("external.orders", "orders", "1=1", WriteMode::Append).await?;
//!
//! // 路径B：按需复制（联邦查询触发）
//! engine.copy("external.orders", "orders", "order_date >= '2024-01-01'", WriteMode::Upsert).await?;
//! ```

use crate::datafusion::foreign_provider::{ExternalSourceKind, ForeignTableMeta};
use crate::datafusion::{PksSessionContext, arrow_conv};
use crate::engine::PksDb;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::error::PksResult;
use crate::storage::pks_backend::{CompactValue, StorageBackend};
use datafusion::arrow::record_batch::RecordBatch;
use std::collections::HashMap;
use std::sync::Arc;

// ===== 写入模式 =====

/// 数据写入模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteMode {
    /// 追加（新增数据，不覆盖）。
    Append,
    /// 覆盖（删除目标表全部数据后再写入）。
    Overwrite,
    /// Upsert（按主键匹配：存在则更新，不存在则插入）。
    Upsert,
}

// ===== 复制统计 =====

/// 复制操作统计。
#[derive(Debug, Clone, Default)]
pub struct CopyStats {
    /// 实际复制行数。
    pub rows_copied: i64,
    /// 外部源总行数（condition 限定前的总数，可能为 0 表示未知）。
    pub rows_in_source: i64,
    /// 跳过行数（类型转换失败）。
    pub rows_skipped: i64,
    /// 复制耗时（秒）。
    pub elapsed_secs: f64,
}

// ===== 复制引擎 =====

/// 统一复制引擎。
///
/// 持有 PKS-DB 引用和 DataFusion 会话上下文，负责把外部表数据搬到 PKS 本地。
pub struct CopyEngine<'a> {
    db: &'a PksDb,
    session: &'a PksSessionContext,
    /// 单批写入的行数（防 OOM 的分批粒度）。
    /// 默认 10_000，可通过 `with_batch_size()` 覆盖（性能调优面板暴露）。
    batch_size: usize,
}

impl<'a> CopyEngine<'a> {
    /// 创建复制引擎（默认批次大小 10_000）。
    pub fn new(db: &'a PksDb, session: &'a PksSessionContext) -> Self {
        Self {
            db,
            session,
            batch_size: 10_000,
        }
    }

    /// 覆盖默认批次大小（单批写入行数）。
    ///
    /// 较小的值降低内存峰值但增加写入轮次；较大的值提升吞吐但占用更多内存。
    /// 链式调用：`CopyEngine::new(db, ctx).with_batch_size(5000)`。
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        if batch_size > 0 {
            self.batch_size = batch_size;
        }
        self
    }

    // ===== 核心复制方法 =====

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
    ///
    /// # 中止语义
    ///
    /// 中止时返回的 `CopyStats.rows_copied` 是**本次调用**写入的行数（不含 start_offset）。
    /// 调方应将 `start_offset + rows_copied` 作为新的 `last_offset` 持久化，
    /// 下次恢复时传入即可跳过已写部分。
    pub async fn copy_cancellable(
        &self,
        external_table: &str,
        pks_table: &str,
        condition: &str,
        mode: WriteMode,
        start_offset: i64,
        on_progress: &(dyn Fn(i64) + Send + Sync),
        should_cancel: &(dyn Fn() -> bool + Send + Sync),
    ) -> crate::error::PksResult<CopyStats> {
        let start = std::time::Instant::now();

        let _write_guard = self
            .db
            .executor
            .acquire_write_lock(pks_table, None)
            .map_err(|e| {
                crate::error::PksError::StorageError(format!(
                    "COPY FROM 获取表写锁失败: {}（可能有并发写操作）",
                    e
                ))
            })?;

        // 1. 推断 schema + 建表（仅首次/Overwrite 时需要；断点续传时表已存在）
        let entity = self.infer_entity_from_external(external_table, pks_table).await?;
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

        // 2. 执行 SELECT
        let sql = format!("SELECT * FROM {} WHERE {}", external_table, condition);

        // 2a. 查询源行数（填充 rows_in_source）。断点续传场景下源行数仍是全量计数。
        // COUNT 失败时静默回退到 0，前端显示"-"。
        let source_row_count = self
            .count_source_rows(external_table, condition)
            .await
            .unwrap_or(0);

        let batches = self
            .session
            .sql(&sql)
            .await
            .map_err(|e| crate::error::PksError::StorageError(format!("DataFusion query failed: {e}")))?;

        // 3. 分批写入 + 每批检查取消 + 跳过 start_offset
        let batch_size = self.batch_size;
        let mut skipped = 0i64; // 本次跳过的行数（断点续传已写部分）
        let mut written = 0i64; // 本次实际写入的行数
        let mut skipped_errors = 0i64; // 本次因类型转换错误跳过的行数

        for chunk in batches.chunks(batch_size) {
            // 每批前检查是否应取消
            if should_cancel() {
                tracing::info!(
                    pks_table,
                    written,
                    skipped,
                    skipped_errors,
                    "复制被取消（用户暂停/取消），返回当前进度"
                );
                return Ok(CopyStats {
                    rows_copied: written,
                    rows_in_source: 0,
                    rows_skipped: skipped_errors,
                    elapsed_secs: start.elapsed().as_secs_f64(),
                });
            }

            let rows_map = record_batches_to_rows_map(chunk);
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
            let rows_with_keys: Vec<(i64, HashMap<String, serde_json::Value>)> = rows_to_write
                .into_iter()
                .enumerate()
                .map(|(i, vals)| {
                    (-(i as i64 + skipped + written + 1), vals)
                })
                .collect();

            // 写入：整批失败时降级为逐行写入，隔离类型转换错误行（计入 rows_skipped）
            let (ok, fail) = Self::write_batch_isolating_errors(
                storage.as_ref(),
                pks_table,
                &rows_with_keys,
                mode,
            )?;
            written += ok;
            skipped_errors += fail;
            on_progress(start_offset + written + skipped_errors); // 上报全局累计已处理行数
        }

        // 4. 更新本地化进度（仅全量复制完成时）
        let is_full_copy = condition.trim() == "1=1"
            || condition.trim().eq_ignore_ascii_case("true");
        if is_full_copy {
            let now = chrono::Utc::now().to_rfc3339();
            let meta = ForeignTableMeta {
                source_id: pks_table.into(),
                source_table: external_table.into(),
                pks_table: pks_table.into(),
                kind: None,
                localized: is_full_copy,
                rows_copied: start_offset + written,
                row_count: start_offset + written,
                last_query_at: None,
                last_copy_at: Some(now.clone()),
            };
            if let Err(e) = persist_foreign_table_meta(self.db, &meta) {
                tracing::warn!(error = %e, table = %pks_table, "持久化外部表元数据失败");
            }
            if let Some(handle) = self.session.get_foreign_table_meta(pks_table) {
                if let Ok(mut m) = handle.write() {
                    m.localized = is_full_copy;
                    m.rows_copied = start_offset + written;
                    m.row_count = start_offset + written;
                    m.last_copy_at = Some(now);
                }
            }
        }

        Ok(CopyStats {
            rows_copied: written,
            rows_in_source: source_row_count,
            rows_skipped: skipped_errors,
            elapsed_secs: start.elapsed().as_secs_f64(),
        })
    }

    /// 写入一批数据，整批失败时降级为逐行写入以隔离错误行。
    /// 返回 (成功行数, 因错误跳过的行数)。
    fn write_batch_isolating_errors(
        storage: &dyn crate::storage::pks_backend::StorageBackend,
        pks_table: &str,
        rows: &[(i64, HashMap<String, serde_json::Value>)],
        mode: WriteMode,
    ) -> crate::error::PksResult<(i64, i64)> {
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
                            "整批写入失败，降级为逐行写入以隔离错误行"
                        );
                    }
                }
            }
            WriteMode::Upsert => {
                match storage.insert_many_with_txn(pks_table, rows, None) {
                    Ok(()) => return Ok((rows.len() as i64, 0)),
                    Err(batch_err) => {
                        tracing::warn!(
                            table = pks_table,
                            error = %batch_err,
                            batch_size = rows.len(),
                            "整批 Upsert 写入失败，降级为逐行写入以隔离错误行"
                        );
                    }
                }
            }
        }

        // 降级：逐行写入，失败的行计入 skipped
        let mut ok = 0i64;
        let mut fail = 0i64;
        for (key, vals) in rows {
            let one = (*key, vals.clone());
            let one_slice = std::slice::from_ref(&one);
            let res = match mode {
                WriteMode::Append | WriteMode::Overwrite => storage.insert_many(pks_table, one_slice),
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
                            "跳过类型转换错误行"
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
            .acquire_write_lock(pks_table, None)
            .map_err(|e| {
                crate::error::PksError::StorageError(format!(
                    "COPY FROM 获取表写锁失败: {}（可能有并发写操作）",
                    e
                ))
            })?;

        // 1. 推断外部表 schema（无论目标表是否存在，都需要 entity 用于建表/重建）
        let entity = self.infer_entity_from_external(external_table, pks_table).await?;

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

        // 3. 执行 SELECT 获取外部数据
        let sql = format!("SELECT * FROM {} WHERE {}", external_table, condition);

        // 3a. 查询源行数（填充 rows_in_source，供前端"源行数"统计卡展示）。
        // COUNT 失败时静默回退到流式累计行数（total_rows），不阻塞复制。
        let source_row_count = self
            .count_source_rows(external_table, condition)
            .await
            .unwrap_or(0);

        let batches = self
            .session
            .sql(&sql)
            .await
            .map_err(|e| crate::error::PksError::StorageError(format!("DataFusion query failed: {e}")))?;

        // 4. 转换 + 分批写入（防 OOM）
        let batch_size = self.batch_size;
        let mut total_rows = 0i64;
        let mut total_skipped = 0i64;

        for chunk in batches.chunks(batch_size) {
            let rows_map = record_batches_to_rows_map(chunk);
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
            let (ok, fail) =
                Self::write_batch_isolating_errors(storage.as_ref(), pks_table, &rows_with_keys, mode)?;
            total_rows += ok;
            total_skipped += fail;
            // 进度回调：上报累计已写入行数
            on_progress(total_rows);
        }

        // 5. 更新本地化进度（__foreign_tables 系统表 + 内存 DashMap）
        let is_full_copy = condition.trim() == "1=1" || condition.trim().eq_ignore_ascii_case("true");
        let now = chrono::Utc::now().to_rfc3339();
        let meta = ForeignTableMeta {
            source_id: pks_table.into(),
            source_table: external_table.into(),
            pks_table: pks_table.into(),
            kind: None,
            localized: is_full_copy,
            rows_copied: total_rows,
            row_count: if is_full_copy { total_rows } else { 0 },
            last_query_at: None,
            last_copy_at: Some(now.clone()),
        };

        // 5a. 持久化到 __foreign_tables 系统表（失败不阻塞复制结果）
        if let Err(e) = persist_foreign_table_meta(self.db, &meta) {
            tracing::warn!(error = %e, table = %pks_table, "持久化外部表元数据失败（不影响复制结果）");
        }

        // 5b. 同步更新内存中的 ForeignTableMeta DashMap
        if let Some(handle) = self.session.get_foreign_table_meta(pks_table) {
            if let Ok(mut m) = handle.write() {
                m.localized = is_full_copy;
                m.rows_copied = total_rows;
                if is_full_copy {
                    m.row_count = total_rows;
                }
                m.last_copy_at = Some(now);
            }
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
        })
    }

    // ===== 辅助方法 =====

    /// 检查 PKS 表是否存在。
    fn table_exists(&self, storage: &dyn StorageBackend, table: &str) -> crate::error::PksResult<bool> {
        // 通过 scan 尝试读取（若表不存在会报错）
        match storage.scan(table) {
            Ok(_) => Ok(true),
            Err(crate::error::PksError::TableNotFound(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// 查询外部表满足 condition 的源行数（用于填充 `CopyStats.rows_in_source`）。
    ///
    /// 执行 `SELECT COUNT(*) FROM <external_table> WHERE <condition>`，从第一个
    /// 非空 batch 的首列（Int64）读取计数值。COUNT 查询失败时静默返回 None，
    /// 调用方回退到流式累计行数，不阻塞主复制流程。
    async fn count_source_rows(
        &self,
        external_table: &str,
        condition: &str,
    ) -> Option<i64> {
        use datafusion::arrow::array::Int64Array;

        // condition 可能含子查询/特殊字符，用括号包裹保证 SQL 合法
        let sql = format!(
            "SELECT COUNT(*) AS cnt FROM {} WHERE ({})",
            external_table, condition
        );
        let batches = self.session.sql(&sql).await.ok()?;
        for batch in &batches {
            if batch.num_rows() == 0 {
                continue;
            }
            // COUNT(*) 在 DataFusion 中返回 Int64 列
            use datafusion::arrow::array::Array;
            let col = batch.column(0);
            if let Some(arr) = col.as_any().downcast_ref::<Int64Array>() {
                if arr.len() > 0 {
                    return Some(arr.value(0));
                }
            }
            // 某些外部源可能返回 Int32/UInt64；尝试数值字符串解析兜底
            if let Some(s) = col.as_any().downcast_ref::<datafusion::arrow::array::StringArray>() {
                if s.len() > 0 {
                    return s.value(0).parse::<i64>().ok();
                }
            }
        }
        None
    }

    /// 从外部表推断 EntityDef（用于自动建表）。
    async fn infer_entity_from_external(
        &self,
        external_table: &str,
        pks_table: &str,
    ) -> crate::error::PksResult<EntityDef> {
        // 通过 DataFusion 查询外部表，取前 0 行获取 schema
        let sql = format!("SELECT * FROM {} LIMIT 0", external_table);
        let batches = self
            .session
            .sql(&sql)
            .await
            .map_err(|e| crate::error::PksError::StorageError(format!("DataFusion schema probe failed: {e}")))?;
        if batches.is_empty() {
            // 极端情况：外部表为空 → 返回空 schema（后续可用 DDL 调整）
            return Ok(EntityDef {
                table_name: pks_table.into(),
                ..Default::default()
            });
        }
        let schema = batches[0].schema();
        Ok(arrow_conv::arrow_schema_to_entity(&schema, pks_table))
    }
}

// ===== 便捷方法 =====

impl<'a> CopyEngine<'a> {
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

// ===== 辅助函数：Row 转换 =====
// RecordBatch → HashMap<String, Value>（与 StorageBackend::insert_many 兼容）

/// RecordBatch → Vec<HashMap<String, Value>>（与 StorageBackend::insert_many 兼容）。
fn record_batches_to_rows_map(
    batches: &[RecordBatch],
) -> Vec<HashMap<String, serde_json::Value>> {
    let json_rows = arrow_conv::record_batches_to_rows(batches);
    json_rows
        .into_iter()
        .filter_map(|v| match v {
            serde_json::Value::Object(map) => {
                Some(map.into_iter().collect::<HashMap<_, _>>())
            }
            _ => None,
        })
        .collect()
}

// ===== Phase 1-4: __foreign_tables 系统表持久化 =====
// 用于持久化外部表本地化进度（与 PksSessionContext::foreign_tables DashMap 互补）。

/// __foreign_tables 系统表名（PKS 内部元数据表，双下划线前缀表示系统表）。
pub const SYS_FOREIGN_TABLES: &str = "__foreign_tables";

/// __foreign_tables 系统表定义（主键 source_id，7 个字段）。
fn foreign_tables_entity_def() -> EntityDef {
    EntityDef {
        table_name: SYS_FOREIGN_TABLES.into(),
        fields: vec![
            FieldDef {
                name: "source_id".into(),
                field_type: FieldType::String,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "source_table".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "pks_table".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "kind".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "localized".into(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
            FieldDef {
                name: "rows_copied".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "row_count".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 确保 __foreign_tables 表存在（幂等）。
///
/// 如果表不存在，则创建；如果已存在则无操作。
/// 供 CopyEngine / PksSessionContext 调用。
pub fn ensure_foreign_tables_table(db: &PksDb) -> PksResult<()> {
    let storage = db.storage();
    match storage.scan(SYS_FOREIGN_TABLES) {
        Ok(_) => Ok(()),
        Err(crate::error::PksError::TableNotFound(_)) => {
            let entity = foreign_tables_entity_def();
            db.create_table(entity)
        }
        Err(e) => Err(e),
    }
}

/// 保存/更新外部表元数据到 __foreign_tables（upsert 语义）。
///
/// 用 source_id 的哈希值作为 key，同一 source_id 重复调用会覆盖旧数据。
pub fn persist_foreign_table_meta(db: &PksDb, meta: &ForeignTableMeta) -> PksResult<()> {
    let storage = db.storage();
    let kind_str = meta
        .kind
        .as_ref()
        .map(|k| k.description())
        .unwrap_or_default();

    // 用 source_id 的哈希值作为 key（确保幂等性）
    let key = (meta.source_id.len() as i64)
        .wrapping_add(meta.source_id.bytes().map(|b| b as i64).sum::<i64>());

    let values = HashMap::from([
        ("source_id".into(), serde_json::Value::String(meta.source_id.clone())),
        ("source_table".into(), serde_json::Value::String(meta.source_table.clone())),
        ("pks_table".into(), serde_json::Value::String(meta.pks_table.clone())),
        ("kind".into(), serde_json::Value::String(kind_str)),
        ("localized".into(), serde_json::Value::Bool(meta.localized)),
        (
            "rows_copied".into(),
            serde_json::Value::Number(meta.rows_copied.into()),
        ),
        (
            "row_count".into(),
            serde_json::Value::Number(meta.row_count.into()),
        ),
    ]);

    storage.insert(SYS_FOREIGN_TABLES, key, values)?;
    Ok(())
}

/// 从 __foreign_tables 加载全部外部表元数据。
///
/// 供 PksSessionContext::new() 恢复内存中的 foreign_tables DashMap。
pub fn load_foreign_tables(db: &PksDb) -> PksResult<Vec<(String, ForeignTableMeta)>> {
    let storage = db.storage();
    let rows = storage.scan(SYS_FOREIGN_TABLES)?;

    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let map: HashMap<String, CompactValue> = row
                .field_names
                .iter()
                .zip(row.values.iter())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();

            let source_id = map.get("source_id")?.as_str()?.to_string();
            let kind_str = map.get("kind")?.as_str().unwrap_or_default();
            let kind = if kind_str.is_empty() {
                None
            } else {
                Some(parse_external_source_kind(&kind_str))
            };

            Some((
                source_id.clone(),
                ForeignTableMeta {
                    source_id,
                    source_table: map.get("source_table")?.as_str().unwrap_or_default().to_string(),
                    pks_table: map.get("pks_table")?.as_str().unwrap_or_default().to_string(),
                    kind,
                    localized: map.get("localized")?.as_bool().unwrap_or(false),
                    rows_copied: map.get("rows_copied")?.as_i64().unwrap_or(0),
                    row_count: map.get("row_count")?.as_i64().unwrap_or(0),
                    last_query_at: map.get("last_query_at").and_then(|v| v.as_str()).map(|s| s.to_string()),
                    last_copy_at: map.get("last_copy_at").and_then(|v| v.as_str()).map(|s| s.to_string()),
                },
            ))
        })
        .collect())
}

/// 从 kind.description() 字符串反解析 ExternalSourceKind（简易实现）。
fn parse_external_source_kind(s: &str) -> ExternalSourceKind {
    if let Some(rest) = s.strip_prefix("CSV:") {
        return ExternalSourceKind::Csv { path: rest.into() };
    }
    if let Some(rest) = s.strip_prefix("Parquet:") {
        return ExternalSourceKind::Parquet { path: rest.into() };
    }
    if let Some(rest) = s.strip_prefix("JSON:") {
        return ExternalSourceKind::Json { path: rest.into() };
    }
    if let Some(rest) = s.strip_prefix("PostgreSQL:") {
        let parts: Vec<&str> = rest.split('.').collect();
        if parts.len() == 2 {
            return ExternalSourceKind::Postgres {
                conn_str: "".into(),
                schema: parts[0].into(),
                table: parts[1].into(),
            };
        }
    }
    if let Some(rest) = s.strip_prefix("MySQL:") {
        let parts: Vec<&str> = rest.split('.').collect();
        if parts.len() == 2 {
            return ExternalSourceKind::MySql {
                conn_str: "".into(),
                schema: parts[0].into(),
                table: parts[1].into(),
            };
        }
    }
    if let Some(rest) = s.strip_prefix("SQLite:") {
        return ExternalSourceKind::Sqlite {
            path: "".into(),
            table: rest.into(),
        };
    }
    if let Some(rest) = s.strip_prefix("Generic:") {
        return ExternalSourceKind::Generic {
            conn_str: "".into(),
            table: rest.into(),
        };
    }
    if let Some(rest) = s.strip_prefix("Arrow:") {
        return ExternalSourceKind::Arrow { path: rest.into() };
    }
    ExternalSourceKind::Generic {
        conn_str: s.into(),
        table: "unknown".into(),
    }
}

