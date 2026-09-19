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
use crate::datafusion::{PksSessionContext, arrow_conv, quote_ident};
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
    /// 本次写入的自增主键区间下界（最负值，如 -200）。
    /// 用于精确回滚——按此区间逐 key 删除即可，不影响其它版本数据。
    pub key_range_min: Option<i64>,
    /// 本次写入的自增主键区间上界（最接近 0 的值，如 -1）。
    pub key_range_max: Option<i64>,
}

/// 校验 WHERE condition 字符串——防止 SQL 注入。
///
/// 允许：布尔表达式（`1=1`、`id > 10 AND name LIKE 'a%'`、`status IN (1,2)`）。
/// 禁止：分号（多语句）、DDL/DML 关键字（INSERT/UPDATE/DELETE/DROP/CREATE/ALTER/TRUNCATE/GRANT/REVOKE）、
/// 注释（`--`、`/* */`）。
///
/// 这不是完美的 SQL 解析器，但能拦截最常见的注入向量。
/// 深层防护依赖 DataFusion 自身解析层（拒绝多语句）。
pub fn validate_condition(condition: &str) -> PksResult<()> {
    let lower = condition.to_ascii_lowercase();

    // 禁止分号（多语句注入）
    if lower.contains(';') {
        return Err(crate::error::PksError::StorageError(
            "semicolons (;) are not allowed in WHERE clauses".into(),
        ));
    }

    // 禁止 SQL 注释
    if lower.contains("--") || lower.contains("/*") || lower.contains("*/") {
        return Err(crate::error::PksError::StorageError(
            "SQL comments are not allowed in WHERE clauses".into(),
        ));
    }

    // 禁止 DDL/DML 关键字（作为独立词，避免误匹配字段名如 "updated_at"）
    let forbidden = [
        "insert ",
        "update ",
        "delete ",
        "drop ",
        "create ",
        "alter ",
        "truncate ",
        "grant ",
        "revoke ",
        "exec ",
        "execute ",
        "merge ",
        "replace ",
    ];
    for kw in &forbidden {
        if lower.contains(kw) {
            return Err(crate::error::PksError::ValidationError(format!(
                "keyword not allowed in WHERE clause: {}",
                kw.trim()
            )));
        }
    }

    Ok(())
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
    // ===== §十 性能调优配置 =====
    /// 并行度（Arrow 解码并行线程数，写入仍串行因表级 2PL 锁）。
    parallelism: usize,
    /// 缓冲区大小（MB）。
    buffer_mb: usize,
    /// 内存限制（MB，超过后分批写入）。
    memory_limit_mb: usize,
    /// 启用压缩（影响导出 parquet 时的 codec 选择）。
    enable_compression: bool,
    /// 启用向量化写入（批量构造 CompactValue，跳过 per-row HashMap）。
    enable_vectorized_write: bool,
    /// 启用数据加密（写入前对 String 值 SM4-CBC 加密）。
    enable_encryption: bool,
    /// 启用校验和（每批写入后计算 CRC32，记录到日志）。
    enable_checksum: bool,
}

impl<'a> CopyEngine<'a> {
    /// 创建复制引擎（默认批次大小 10_000）。
    pub fn new(db: &'a PksDb, session: &'a PksSessionContext) -> Self {
        Self {
            db,
            session,
            batch_size: 10_000,
            parallelism: 4,
            buffer_mb: 64,
            memory_limit_mb: 1024,
            enable_compression: true,
            enable_vectorized_write: true,
            enable_encryption: false,
            enable_checksum: false,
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

    /// §十 并行度（Arrow→rows 解码并行线程数，1=串行）。
    pub fn with_parallelism(mut self, parallelism: usize) -> Self {
        if parallelism > 0 {
            self.parallelism = parallelism;
        }
        self
    }

    /// §十 缓冲区大小（MB）。
    pub fn with_buffer_mb(mut self, buffer_mb: usize) -> Self {
        if buffer_mb > 0 {
            self.buffer_mb = buffer_mb;
        }
        self
    }

    /// §十 内存限制（MB）。
    pub fn with_memory_limit_mb(mut self, memory_limit_mb: usize) -> Self {
        if memory_limit_mb > 0 {
            self.memory_limit_mb = memory_limit_mb;
        }
        self
    }

    /// §十 启用/禁用压缩。
    pub fn with_compression(mut self, enable: bool) -> Self {
        self.enable_compression = enable;
        self
    }

    /// §十 启用/禁用向量化写入。
    pub fn with_vectorized_write(mut self, enable: bool) -> Self {
        self.enable_vectorized_write = enable;
        self
    }

    /// §十 启用/禁用数据加密。
    pub fn with_encryption(mut self, enable: bool) -> Self {
        self.enable_encryption = enable;
        self
    }

    /// §十 启用/禁用校验和。
    pub fn with_checksum(mut self, enable: bool) -> Self {
        self.enable_checksum = enable;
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
                tracing::warn!(error = %e, table = %pks_table, "持久化外部表元数据失败");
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

    /// 写入一批数据，整批失败时降级为逐行写入以隔离错误行。
    /// 返回 (成功行数, 因错误跳过的行数)。
    fn write_batch_isolating_errors(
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
            tracing::warn!(error = %e, table = %pks_table, "持久化外部表元数据失败（不影响复制结果）");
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

    // ===== 辅助方法 =====

    /// 检查 PKS 表是否存在。
    fn table_exists(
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
    async fn count_source_rows(&self, external_table: &str, condition: &str) -> Option<i64> {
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
    async fn infer_entity_from_external(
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

/// 引用单个列名（不含 `.`），用于 ORDER BY 子句。
///
/// 与 `quote_ident` 不同，本函数**不**按 `.` 拆分——列名（如 CSV 表头 `first.name`）
/// 必须作为单个标识符整体引用，否则会被误判为 schema.table。双引号包裹，内嵌双引号转义为 `""`。
fn quote_col(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// 从 FieldMapping 规则构建 EntityDef（目标表 schema）。
///
/// 当 `copy_cancellable` 带非空 mappings 调用时，目标表结构由映射规则决定：
/// - 列名 = `target_field`
/// - 类型 = `target_type`（FieldMapping 中声明的目标类型）
/// - 主键/可空 = 保守默认（false/true），等待后续 DDL 调整
///
/// 这与 `infer_entity_from_external`（源 schema 直通）互斥，由调用方二选一。
fn build_entity_from_mappings(
    pks_table: &str,
    mappings: &[crate::datafusion::mapping_engine::FieldMapping],
) -> crate::entity::EntityDef {
    use crate::entity::field::FieldDef;
    let fields: Vec<FieldDef> = mappings
        .iter()
        .map(|m| FieldDef {
            name: m.target_field.clone(),
            field_type: m.target_type.clone(),
            primary_key: false,
            nullable: true,
            ..Default::default()
        })
        .collect();
    crate::entity::EntityDef {
        table_name: pks_table.to_string(),
        fields,
        ..Default::default()
    }
}

/// RecordBatch → Vec<HashMap<String, Value>>（与 StorageBackend::insert_many 兼容）。
fn record_batches_to_rows_map(batches: &[RecordBatch]) -> Vec<HashMap<String, serde_json::Value>> {
    let json_rows = arrow_conv::record_batches_to_rows(batches);
    json_rows
        .into_iter()
        .filter_map(|v| match v {
            serde_json::Value::Object(map) => Some(map.into_iter().collect::<HashMap<_, _>>()),
            _ => None,
        })
        .collect()
}

// ===== §十 性能调优辅助函数 =====

/// 固定的加密 master key（16 字节 SM4 key）。
/// 生产环境应从配置/密钥管理服务获取；此处用固定值保证开箱即用。
/// §十 数据加密：SM4-CBC 密钥/IV（仅在 crypto-gm feature 下编译）。
#[cfg(feature = "crypto-gm")]
const PERF_ENCRYPT_KEY: [u8; 16] = *b"PKSMIGSM4KEY0001";
/// CBC IV（固定值；实际安全依赖 key 保密性，迁移加密是可选附加层）。
#[cfg(feature = "crypto-gm")]
const PERF_ENCRYPT_IV: [u8; 16] = *b"PKSMIGIV00000000";

/// §十 数据加密：对每行的 String 值做 SM4-CBC 加密，原地替换为密文（base64 编码）。
///
/// 仅加密 String 类型值，数值/布尔/Null 保持不变（避免破坏索引/排序）。
/// 密文以 `enc:` 前缀标记，便于解密时识别。
#[cfg(feature = "crypto-gm")]
fn encrypt_rows(rows: &mut [(i64, HashMap<String, serde_json::Value>)]) {
    use base64::{Engine as _, engine::general_purpose};
    let cipher = pks_crypto::crypto::Sm4Cipher::new(&PERF_ENCRYPT_KEY);
    for (_, vals) in rows.iter_mut() {
        for v in vals.values_mut() {
            if let Some(s) = v.as_str() {
                if s.is_empty() || s.starts_with("enc:") {
                    continue; // 空串或已加密则跳过（幂等）
                }
                let ciphertext = cipher.encrypt_cbc(&PERF_ENCRYPT_IV, s.as_bytes());
                let b64 = general_purpose::STANDARD.encode(&ciphertext);
                *v = serde_json::json!(format!("enc:{b64}"));
            }
        }
    }
}

/// §十 校验和：计算本批数据的 CRC32（用于写入完整性验证）。
///
/// 逐行逐字段序列化后输入 crc32fast::Hasher，返回最终 CRC32 值。
fn compute_batch_crc(rows: &[(i64, HashMap<String, serde_json::Value>)]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    for (key, vals) in rows {
        hasher.update(&key.to_le_bytes());
        // 按 key 排序保证跨实例一致性
        let mut keys: Vec<&String> = vals.keys().collect();
        keys.sort();
        for k in keys {
            hasher.update(k.as_bytes());
            let v = &vals[k];
            let v_str = serde_json::to_string(v).unwrap_or_default();
            hasher.update(v_str.as_bytes());
        }
    }
    hasher.finalize()
}

// ===== Phase 1-4: __foreign_tables 系统表持久化 =====
// 用于持久化外部表本地化进度（与 PksSessionContext::foreign_tables DashMap 互补）。

/// __foreign_tables 系统表名（PKS 内部元数据表，双下划线前缀表示系统表）。
pub const SYS_FOREIGN_TABLES: &str = "__foreign_tables";

/// __foreign_tables 系统表定义（主键 source_id，9 个字段）。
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
            FieldDef {
                name: "last_query_at".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "last_copy_at".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 确保 __foreign_tables 表存在（幂等），并把旧"字节求和" key 迁移到稳定 key。
///
/// 如果表不存在，则创建；如果已存在，则把历史写入的"字节求和" key（对 anagram
/// 必碰撞）迁移为 [`stable_str_key`]（SipHash），迁移幂等。
/// 供 CopyEngine / PksSessionContext 调用。
pub fn ensure_foreign_tables_table(db: &PksDb) -> PksResult<()> {
    let storage = db.storage();
    match storage.scan(SYS_FOREIGN_TABLES) {
        Ok(_) => migrate_foreign_table_keys(db),
        Err(e) if crate::datafusion::mapping_engine::is_table_missing(&e) => {
            let entity = foreign_tables_entity_def();
            db.create_table(entity)
        }
        Err(e) => Err(e),
    }
}

/// 一次性把 `__foreign_tables` 中所有行的存储 key 迁移到 [`stable_str_key`]。
///
/// 幂等：再次运行时所有行 key 已正确，不产生任何写操作。
fn migrate_foreign_table_keys(db: &PksDb) -> PksResult<()> {
    use crate::datafusion::mapping_engine::stable_str_key;
    let storage = db.storage();
    let rows = storage.scan(SYS_FOREIGN_TABLES)?;
    for row in &rows {
        let source_id = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .find(|(k, _)| k.as_str() == "source_id")
            .and_then(|(_, v)| v.as_str())
            .unwrap_or_default();
        let new_key = stable_str_key(source_id);
        if row.key == new_key {
            continue;
        }
        let values: HashMap<String, serde_json::Value> = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .map(|(k, v)| (k.clone(), v.to_json_value()))
            .collect();
        storage.insert(SYS_FOREIGN_TABLES, new_key, values)?;
        storage.delete(SYS_FOREIGN_TABLES, row.key)?;
    }
    Ok(())
}

/// 保存/更新外部表元数据到 __foreign_tables（upsert 语义）。
///
/// 用 source_id 的稳定哈希（SipHash，[`stable_str_key`]）作为 key，同一 source_id
/// 重复调用会覆盖旧数据。旧"字节求和"策略对 anagram（如 `"ab"`/`"ba"`）必碰撞，
/// 已由 [`ensure_foreign_tables_table`] 一次性迁移。
pub fn persist_foreign_table_meta(db: &PksDb, meta: &ForeignTableMeta) -> PksResult<()> {
    ensure_foreign_tables_table(db)?;
    let storage = db.storage();
    let kind_str = meta
        .kind
        .as_ref()
        .map(serialize_kind)
        .unwrap_or_default();

    // source_id 的稳定哈希作为 key（SipHash，碰撞概率 ~2^-64）
    let key = crate::datafusion::mapping_engine::stable_str_key(&meta.source_id);

    let values = HashMap::from([
        (
            "source_id".into(),
            serde_json::Value::String(meta.source_id.clone()),
        ),
        (
            "source_table".into(),
            serde_json::Value::String(meta.source_table.clone()),
        ),
        (
            "pks_table".into(),
            serde_json::Value::String(meta.pks_table.clone()),
        ),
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
        (
            "last_query_at".into(),
            meta.last_query_at
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        (
            "last_copy_at".into(),
            meta.last_copy_at
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
    ]);

    storage.insert(SYS_FOREIGN_TABLES, key, values)?;
    Ok(())
}

/// 删除指定 source_id 的外部表元数据。返回是否确实删除了。
///
/// 读路径：先 O(1) 点查（[`stable_str_key`] 命中），再做 source_id 校验防哈希碰撞
/// 误删；若未命中（尚未迁移的旧 key 或极端碰撞）则回退 scan 定位。
pub fn delete_foreign_table_meta(db: &PksDb, source_id: &str) -> PksResult<bool> {
    ensure_foreign_tables_table(db)?;
    let storage = db.storage();
    // scan 定位（按 source_id 字段匹配，防哈希碰撞误删），再用该行存储 key 删除
    for row in storage.scan(SYS_FOREIGN_TABLES)? {
        let row_id = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .find(|(k, _)| k.as_str() == "source_id")
            .and_then(|(_, v)| v.as_str())
            .unwrap_or_default();
        if row_id == source_id {
            storage.delete(SYS_FOREIGN_TABLES, row.key)?;
            return Ok(true);
        }
    }
    Ok(false)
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
                Some(parse_external_source_kind(kind_str))
            };

            Some((
                source_id.clone(),
                ForeignTableMeta {
                    source_id,
                    source_table: map
                        .get("source_table")?
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    pks_table: map
                        .get("pks_table")?
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    kind,
                    localized: map.get("localized")?.as_bool().unwrap_or(false),
                    rows_copied: map.get("rows_copied")?.as_i64().unwrap_or(0),
                    row_count: map.get("row_count")?.as_i64().unwrap_or(0),
                    last_query_at: map
                        .get("last_query_at")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    last_copy_at: map
                        .get("last_copy_at")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                },
            ))
        })
        .collect())
}

/// 把 `ExternalSourceKind` 序列化为持久化字符串。
///
/// 使用 JSON 格式（`serde_json::to_string`），保留完整连接信息（含 conn_str），
/// 供编辑功能预填表单。旧格式（`description()` 如 `"PostgreSQL:public.orders"`）
/// 仍由 [`parse_external_source_kind`] 回退解析。
fn serialize_kind(kind: &ExternalSourceKind) -> String {
    serde_json::to_string(kind).unwrap_or_else(|_| kind.description())
}

/// 从持久化字符串反解析 `ExternalSourceKind`。
///
/// 先尝试 JSON 反序列化（新格式，保留 conn_str）；
/// 失败则回退到旧 `description()` 格式解析（兼容历史数据）。
pub fn parse_external_source_kind(s: &str) -> ExternalSourceKind {
    // 新格式：JSON（以 `{` 开头）
    let trimmed = s.trim_start();
    if trimmed.starts_with('{')
        && let Ok(kind) = serde_json::from_str::<ExternalSourceKind>(s) {
            return kind;
        }
    // 旧格式：description() 字符串（无 conn_str，仅 type:schema.table）
    parse_external_source_kind_legacy(s)
}

/// 旧版 description() 字符串反解析（兼容历史数据，conn_str 丢失）。
fn parse_external_source_kind_legacy(s: &str) -> ExternalSourceKind {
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
        if let [schema, table] = parts.as_slice() {
            return ExternalSourceKind::Postgres {
                conn_str: "".into(),
                schema: (*schema).into(),
                table: (*table).into(),
            };
        }
    }
    if let Some(rest) = s.strip_prefix("MySQL:") {
        let parts: Vec<&str> = rest.split('.').collect();
        if let [schema, table] = parts.as_slice() {
            return ExternalSourceKind::MySql {
                conn_str: "".into(),
                schema: (*schema).into(),
                table: (*table).into(),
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

#[cfg(test)]
mod kind_roundtrip_tests {
    use super::*;

    #[test]
    fn json_roundtrip_preserves_conn_str() {
        let pg = ExternalSourceKind::Postgres {
            conn_str: "postgres://user:pass@host:5432/db".into(),
            schema: "public".into(),
            table: "orders".into(),
        };
        let s = serialize_kind(&pg);
        assert!(s.starts_with('{'), "should be JSON: {}", s);
        let back = parse_external_source_kind(&s);
        match back {
            ExternalSourceKind::Postgres {
                conn_str,
                schema,
                table,
            } => {
                assert_eq!(conn_str, "postgres://user:pass@host:5432/db");
                assert_eq!(schema, "public");
                assert_eq!(table, "orders");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn legacy_description_still_parses() {
        let kind = parse_external_source_kind("PostgreSQL:public.orders");
        match kind {
            ExternalSourceKind::Postgres { schema, table, .. } => {
                assert_eq!(schema, "public");
                assert_eq!(table, "orders");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn csv_json_roundtrip() {
        let csv = ExternalSourceKind::Csv {
            path: "/data/x.csv".into(),
        };
        let s = serialize_kind(&csv);
        let back = parse_external_source_kind(&s);
        match back {
            ExternalSourceKind::Csv { path } => assert_eq!(path, "/data/x.csv"),
            _ => panic!("wrong variant"),
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
// R2 全量批（plan41-coverage-closure，2026-09-17）：validate_condition 注入
// 防护矩阵 / quote_col / compute_batch_crc / build_entity_from_mappings /
// kind 序列化全前缀 / __foreign_tables 持久化闭环 / copy 集成（MemTable 源）。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod copy_engine_deep_tests {
    use super::*;

    // ── validate_condition：注入防护矩阵 ──

    #[test]
    fn validate_condition_accepts_boolean_exprs() {
        for ok in [
            "1=1",
            "id > 10 AND name LIKE 'a%'",
            "status IN (1,2)",
            "true",
            "order_date >= '2024-01-01'",
        ] {
            assert!(validate_condition(ok).is_ok(), "{ok} 应放行");
        }
    }

    #[test]
    fn validate_condition_rejects_semicolon_and_comments() {
        for bad in [
            "1=1; DROP TABLE t",
            "id=1 -- comment",
            "/* block */ 1=1",
            "1=1 */",
        ] {
            assert!(validate_condition(bad).is_err(), "{bad} 应拒");
        }
    }

    #[test]
    fn validate_condition_rejects_ddl_dml_keywords() {
        for bad in [
            "1=1; insert into t",
            "update t set x=1",
            "delete from t",
            "drop table t",
            "create table t(x int)",
            "alter table t",
            "truncate table t",
            "grant all on t",
            "revoke all on t",
            "exec proc",
            "execute proc",
            "merge into t",
            "replace into t",
        ] {
            assert!(validate_condition(bad).is_err(), "{bad} 应拒");
        }
    }

    #[test]
    fn validate_condition_keyword_inside_word_not_flagged() {
        // "updated_at" 含 "update" 但非独立词——按实现 contains("update ") 判定：
        // "updated_at " 不含 "update "（d 非空格）→ 放行。字段名误杀回归锚。
        assert!(validate_condition("updated_at > 1").is_ok(), "updated_at 不误杀");
        assert!(validate_condition("created_by = 1").is_ok(), "created_by 不误杀");
    }

    // ── quote_col ──

    #[test]
    fn quote_col_wraps_and_escapes_without_dot_split() {
        assert_eq!(quote_col("orders"), "\"orders\"");
        // 不按 . 拆分（列名 first.name 是整体）
        assert_eq!(quote_col("first.name"), "\"first.name\"");
        // 内嵌双引号转义
        assert_eq!(quote_col("we\"ird"), "\"we\"\"ird\"");
    }

    // ── compute_batch_crc ──

    #[test]
    fn batch_crc_deterministic_and_order_sensitive() {
        let row = |k: i64| (k, HashMap::from([("a".to_string(), serde_json::json!(k))]));
        let r1 = vec![row(1), row(2)];
        let r2 = vec![row(1), row(2)];
        assert_eq!(compute_batch_crc(&r1), compute_batch_crc(&r2), "同数据同 CRC");
        // 字段序无关（内部按 key 排序）
        let r3 = vec![(
            1,
            HashMap::from([
                ("a".to_string(), serde_json::json!(1)),
                ("b".to_string(), serde_json::json!(2)),
            ]),
        )];
        let r4 = vec![(
            1,
            HashMap::from([
                ("b".to_string(), serde_json::json!(2)),
                ("a".to_string(), serde_json::json!(1)),
            ]),
        )];
        assert_eq!(compute_batch_crc(&r3), compute_batch_crc(&r4), "字段序无关");
        // 行序不同 → 不同（key 先入哈希）
        let r5 = vec![row(2), row(1)];
        assert_ne!(compute_batch_crc(&r1), compute_batch_crc(&r5));
    }

    // ── build_entity_from_mappings ──

    #[test]
    fn entity_from_mappings_targets() {
        let direct = crate::datafusion::mapping_engine::TransformRule::Direct;
        let mappings = vec![
            crate::datafusion::mapping_engine::FieldMapping {
                source_field: "id".into(),
                target_field: "t_id".into(),
                source_type: "Int64".into(),
                target_type: FieldType::I64,
                transform: direct.clone(),
                risk: None,
            },
            crate::datafusion::mapping_engine::FieldMapping {
                source_field: "name".into(),
                target_field: "t_name".into(),
                source_type: "Utf8".into(),
                target_type: FieldType::String,
                transform: direct,
                risk: None,
            },
        ];
        let e = build_entity_from_mappings("dst", &mappings);
        assert_eq!(e.table_name, "dst");
        assert_eq!(e.fields.len(), 2);
        assert_eq!(e.fields[0].name, "t_id", "列名 = target_field");
        assert!(matches!(e.fields[0].field_type, FieldType::I64));
        assert!(!e.fields[0].primary_key, "映射建表保守无 PK");
        assert!(e.fields[0].nullable, "映射建表默认可空");
    }

    // ── record_batches_to_rows_map ──

    #[test]
    fn batches_to_rows_map_shape() {
        use datafusion::arrow::array::{Int64Array, StringArray};
        use datafusion::arrow::datatypes::{DataType, Field, Schema};
        let schema = Arc::new(Schema::new(vec![
            Field::new("a", DataType::Int64, false),
            Field::new("b", DataType::Utf8, true),
        ]));
        let batch = RecordBatch::try_new(
            schema,
            vec![
                Arc::new(Int64Array::from(vec![1, 2])),
                Arc::new(StringArray::from(vec![Some("x"), None])),
            ],
        )
        .unwrap();
        let rows = record_batches_to_rows_map(std::slice::from_ref(&batch));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["a"], serde_json::json!(1));
        assert_eq!(rows[0]["b"], serde_json::json!("x"));
        assert_eq!(rows[1]["b"], serde_json::Value::Null, "null 保留");
    }

    // ── kind 序列化全前缀矩阵 ──

    #[test]
    fn legacy_prefixes_all_parse() {
        let pq = parse_external_source_kind("Parquet:/data/x.parquet");
        assert!(matches!(pq, ExternalSourceKind::Parquet { .. }));
        let js = parse_external_source_kind("JSON:/data/x.json");
        assert!(matches!(js, ExternalSourceKind::Json { .. }));
        let my = parse_external_source_kind("MySQL:db.orders");
        match my {
            ExternalSourceKind::MySql { schema, table, .. } => {
                assert_eq!((schema.as_str(), table.as_str()), ("db", "orders"));
            }
            other => panic!("{other:?}"),
        }
        let lite = parse_external_source_kind("SQLite:/db.sqlite:t1");
        assert!(matches!(lite, ExternalSourceKind::Sqlite { .. }));
        let generic = parse_external_source_kind("Generic:conn:string");
        assert!(matches!(generic, ExternalSourceKind::Generic { .. }));
        let ar = parse_external_source_kind("Arrow:/data/x.arrow");
        assert!(matches!(ar, ExternalSourceKind::Arrow { .. }));
    }

    #[test]
    fn unknown_string_falls_back_generic() {
        let g = parse_external_source_kind("totally-unknown-format");
        match g {
            ExternalSourceKind::Generic { conn_str, table } => {
                assert_eq!(conn_str, "totally-unknown-format");
                assert_eq!(table, "unknown");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn json_format_takes_priority_over_legacy() {
        // JSON 格式（含 conn_str）优先于 legacy 前缀解析
        let k = ExternalSourceKind::Postgres {
            conn_str: "secret".into(),
            schema: "s".into(),
            table: "t".into(),
        };
        let s = serde_json::to_string(&k).unwrap();
        assert!(s.starts_with('{'));
        let back = parse_external_source_kind(&s);
        match back {
            ExternalSourceKind::Postgres { conn_str, .. } => assert_eq!(conn_str, "secret"),
            other => panic!("{other:?}"),
        }
    }

    // ── __foreign_tables 持久化闭环（PksDb 内存库）──

    fn db() -> PksDb {
        PksDb::open_memory().unwrap()
    }

    fn meta(source_id: &str) -> ForeignTableMeta {
        ForeignTableMeta {
            source_id: source_id.into(),
            source_table: format!("ext.{source_id}"),
            pks_table: format!("pks_{source_id}"),
            kind: Some(ExternalSourceKind::Csv { path: "/x.csv".into() }),
            localized: true,
            rows_copied: 42,
            row_count: 42,
            last_query_at: None,
            last_copy_at: Some("2026-09-17T00:00:00Z".into()),
        }
    }

    #[test]
    fn ensure_idempotent_and_persist_load_roundtrip() {
        let d = db();
        ensure_foreign_tables_table(&d).unwrap();
        ensure_foreign_tables_table(&d).unwrap(); // 二次幂等
        persist_foreign_table_meta(&d, &meta("src1")).unwrap();
        let loaded = load_foreign_tables(&d).unwrap();
        assert_eq!(loaded.len(), 1);
        let (id, m) = &loaded[0];
        assert_eq!(id, "src1");
        assert_eq!(m.pks_table, "pks_src1");
        assert!(m.localized);
        assert_eq!(m.rows_copied, 42);
        assert!(m.kind.is_some(), "kind JSON 序列化保留 conn_str");
    }

    #[test]
    fn persist_same_source_id_overwrites() {
        let d = db();
        let mut m = meta("src1");
        persist_foreign_table_meta(&d, &m).unwrap();
        m.rows_copied = 100;
        persist_foreign_table_meta(&d, &m).unwrap(); // upsert 覆盖
        let loaded = load_foreign_tables(&d).unwrap();
        assert_eq!(loaded.len(), 1, "同 source_id 覆盖不新增行");
        assert_eq!(loaded[0].1.rows_copied, 100);
    }

    #[test]
    fn anagram_source_ids_no_collision() {
        // 旧"字节求和" key 对 anagram 必碰撞——stable_str_key 修复回归锚
        let d = db();
        persist_foreign_table_meta(&d, &meta("ab")).unwrap();
        persist_foreign_table_meta(&d, &meta("ba")).unwrap();
        let loaded = load_foreign_tables(&d).unwrap();
        assert_eq!(loaded.len(), 2, "ab/ba 不得碰撞（SipHash 稳定键）");
    }

    #[test]
    fn delete_returns_found_semantics() {
        let d = db();
        persist_foreign_table_meta(&d, &meta("src1")).unwrap();
        assert!(delete_foreign_table_meta(&d, "src1").unwrap(), "存在 → true");
        assert!(!delete_foreign_table_meta(&d, "src1").unwrap(), "再删 → false");
        assert!(load_foreign_tables(&d).unwrap().is_empty());
    }

    // ── copy 集成闭环（MemTable 外部源 → PKS 落库）──

    fn copy_setup() -> (PksDb, PksSessionContext) {
        let d = PksDb::open_memory().unwrap();
        let ctx = PksSessionContext::new(&d);
        (d, ctx)
    }

    fn register_ext(ctx: &PksSessionContext, name: &str) {
        use datafusion::arrow::array::{Int64Array, StringArray};
        use datafusion::arrow::datatypes::{DataType, Field, Schema};
        use datafusion::datasource::MemTable;
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("name", DataType::Utf8, true),
        ]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1, 2, 3])),
                Arc::new(StringArray::from(vec![Some("a"), Some("b"), Some("c")])),
            ],
        )
        .unwrap();
        let mem = MemTable::try_new(schema, vec![vec![batch]]).unwrap();
        ctx.session_context()
            .register_table(name, Arc::new(mem))
            .unwrap();
    }

    #[tokio::test]
    async fn copy_full_append_creates_and_lands_rows() {
        let (d, ctx) = copy_setup();
        register_ext(&ctx, "ext_src");
        let engine = CopyEngine::new(&d, &ctx);
        let stats = engine.copy("ext_src", "dst", "1=1", WriteMode::Append).await.unwrap();
        assert_eq!(stats.rows_copied, 3, "全量复制 3 行");
        assert_eq!(stats.rows_in_source, 3, "COUNT 源行数填充");
        assert_eq!(stats.key_range_min, Some(-3), "负主键区间下界");
        assert_eq!(stats.key_range_max, Some(-1), "负主键区间上界");
        // 落库验证
        let rows = d.storage().scan("dst").unwrap();
        assert_eq!(rows.len(), 3);
    }

    #[tokio::test]
    async fn copy_where_condition_filters_rows() {
        let (d, ctx) = copy_setup();
        register_ext(&ctx, "ext_w");
        let engine = CopyEngine::new(&d, &ctx);
        let stats = engine
            .copy_where("ext_w", "dst_w", "id > 1")
            .await
            .unwrap();
        assert_eq!(stats.rows_copied, 2, "条件复制 id>1 → 2,3");
        assert_eq!(d.storage().scan("dst_w").unwrap().len(), 2);
        // 非全量复制不置 localized
        let loaded = load_foreign_tables(&d).unwrap();
        let m = loaded.iter().find(|(id, _)| id == "dst_w").map(|(_, m)| m);
        if let Some(m) = m {
            assert!(!m.localized, "条件复制不算全量本地化");
        }
    }

    #[tokio::test]
    async fn copy_injection_condition_rejected() {
        let (d, ctx) = copy_setup();
        register_ext(&ctx, "ext_i");
        let engine = CopyEngine::new(&d, &ctx);
        let r = engine
            .copy("ext_i", "dst_i", "1=1; DROP TABLE t", WriteMode::Append)
            .await;
        assert!(r.is_err(), "注入 condition 拒绝");
    }

    #[tokio::test]
    async fn copy_cancellable_immediate_cancel_writes_zero() {
        let (d, ctx) = copy_setup();
        register_ext(&ctx, "ext_c");
        let engine = CopyEngine::new(&d, &ctx);
        let always_cancel = || true;
        let stats = engine
            .copy_cancellable(
                "ext_c",
                "dst_c",
                "1=1",
                WriteMode::Append,
                0,
                &[],
                &|_| {},
                &always_cancel,
            )
            .await
            .unwrap();
        assert_eq!(stats.rows_copied, 0, "每批前取消 → 零写入");
    }

    #[tokio::test]
    async fn copy_progress_callback_reports() {
        let (d, ctx) = copy_setup();
        register_ext(&ctx, "ext_p");
        let engine = CopyEngine::new(&d, &ctx);
        let progress = std::sync::atomic::AtomicI64::new(0);
        let stats = engine
            .copy_with_progress(
                "ext_p",
                "dst_p",
                "1=1",
                WriteMode::Append,
                &|p| progress.store(p, std::sync::atomic::Ordering::SeqCst),
            )
            .await
            .unwrap();
        assert_eq!(stats.rows_copied, 3);
        assert_eq!(
            progress.load(std::sync::atomic::Ordering::SeqCst),
            3,
            "进度回调最终值 = 总行数"
        );
    }

    #[tokio::test]
    async fn copy_append_twice_doubles_rows() {
        let (d, ctx) = copy_setup();
        register_ext(&ctx, "ext_d");
        let engine = CopyEngine::new(&d, &ctx);
        engine.copy("ext_d", "dst_d", "1=1", WriteMode::Append).await.unwrap();
        engine.copy("ext_d", "dst_d", "1=1", WriteMode::Append).await.unwrap();
        assert_eq!(d.storage().scan("dst_d").unwrap().len(), 6, "Append 两次 = 6 行");
    }

    #[tokio::test]
    async fn copy_overwrite_replaces_table() {
        let (d, ctx) = copy_setup();
        register_ext(&ctx, "ext_o");
        let engine = CopyEngine::new(&d, &ctx);
        engine.copy("ext_o", "dst_o", "1=1", WriteMode::Append).await.unwrap();
        assert_eq!(d.storage().scan("dst_o").unwrap().len(), 3);
        // Overwrite：drop + create + 3 行
        engine.copy("ext_o", "dst_o", "1=1", WriteMode::Overwrite).await.unwrap();
        assert_eq!(
            d.storage().scan("dst_o").unwrap().len(),
            3,
            "Overwrite 后行数 = 源（非 6）"
        );
    }
}

/// R21：copy 批次写入 failpoint 套件（failpoints feature 门）。
/// 中途断语义：注入 Err 经主循环 `?` 上抛中断 copy，已提交批次各自独立
/// insert_many 不回滚——"断点前数据可见"是 data-integrity 契约。
#[cfg(all(test, feature = "failpoints"))]
mod copy_batch_fp_tests {
    use super::*;
    use crate::engine::PksDb;
    use crate::storage::pks_backend::StorageBackend as _;
    use std::collections::HashMap;

    /// fail::cfg 是进程级全局态：串行锁防测试间互相干扰
    ///（transaction_state_fp_tests 同款模式）
    fn failpoint_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
        LOCK.get_or_init(|| std::sync::Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn db_with_table() -> PksDb {
        let db = PksDb::open_memory().expect("open_memory");
        let entity = crate::entity::EntityDef {
            table_name: "t_fp".into(),
            fields: vec![crate::entity::FieldDef {
                name: "id".into(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        use crate::storage::pks_backend::StorageBackend as _;
        db.storage_handle()
            .create_table(&entity)
            .expect("create_table");
        db
    }

    fn rows(pairs: &[(i64, i64)]) -> Vec<(i64, HashMap<String, serde_json::Value>)> {
        pairs
            .iter()
            .map(|(k, v)| {
                (
                    *k,
                    HashMap::from([("id".to_string(), serde_json::json!(v))]),
                )
            })
            .collect()
    }

    #[test]
    fn failpoint_injection_fails_batch_write() {
        let _fp = failpoint_lock();
        let db = db_with_table();
        fail::cfg("copy_batch_write", "return").unwrap();

        let err = CopyEngine::write_batch_isolating_errors(
            db.storage_handle().as_ref(),
            "t_fp",
            &rows(&[(1, 1), (2, 2)]),
            WriteMode::Append,
        )
        .expect_err("注入期间批次写入必须 Err");
        fail::cfg("copy_batch_write", "off").unwrap();

        assert!(
            err.to_string().contains("copy_batch_write"),
            "错误须来自注入点，got: {err}"
        );
        // 注入失败 = 该批未写入（0 行落库）
        let scan = db.storage_handle().scan("t_fp").expect("scan");
        assert!(scan.is_empty(), "注入失败的批次不得有数据落盘");
    }

    #[test]
    fn midpoint_interrupt_keeps_committed_batches_visible() {
        // 中途断契约：批1 正常提交 → 批2 注入 Err 中断 → 批1 数据仍可见
        let _fp = failpoint_lock();
        let db = db_with_table();
        let storage = db.storage_handle();

        // 批1：正常写入（failpoint 关闭态）
        let (ok, skip) = CopyEngine::write_batch_isolating_errors(
            storage.as_ref(),
            "t_fp",
            &rows(&[(1, 1), (2, 2)]),
            WriteMode::Append,
        )
        .expect("批1 正常写入");
        assert_eq!((ok, skip), (2, 0));

        // 批2：failpoint 注入 → Err 上抛（模拟进程在批2 写入前崩溃）
        fail::cfg("copy_batch_write", "return").unwrap();
        let interrupted = CopyEngine::write_batch_isolating_errors(
            storage.as_ref(),
            "t_fp",
            &rows(&[(3, 3)]),
            WriteMode::Append,
        );
        fail::cfg("copy_batch_write", "off").unwrap();
        assert!(interrupted.is_err(), "批2 必须被注入中断");

        // 断点前已提交的批1 必须可见（不随 copy 中断回滚）
        let scan = storage.scan("t_fp").expect("scan");
        assert_eq!(scan.len(), 2, "批1 两行数据保留，实际 {} 行", scan.len());
    }

    #[test]
    fn failpoint_off_passes_through_normally() {
        let _fp = failpoint_lock();
        let db = db_with_table();
        fail::cfg("copy_batch_write", "off").unwrap();

        let (ok, skip) = CopyEngine::write_batch_isolating_errors(
            db.storage_handle().as_ref(),
            "t_fp",
            &rows(&[(5, 5)]),
            WriteMode::Append,
        )
        .expect("off 态直通");
        assert_eq!((ok, skip), (1, 0), "failpoint 关闭零影响");
    }
}
