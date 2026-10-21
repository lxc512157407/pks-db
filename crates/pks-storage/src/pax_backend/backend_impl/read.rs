//! read 域方法体（自 backend_impl.rs 抽壳下沉，方法体 1:1）。

//! StorageBackend trait 实现
//!
//! 将 PaxBackend 的 StorageBackend trait 实现从 mod.rs 拆分出来，
//! 以满足单文件不超过 300 行的架构约束。
//! 辅助函数和部分方法体已拆至 backend_helpers.rs。

use super::super::backend_helpers::{apply_atomic_column_update, compact_values_to_map};
use super::super::*;
use pks_common::backend_utils::Transaction;
use pks_common::entity::EntityDef;
use pks_common::error::PksError;
use pks_common::storage_backend::StorageBackend;
use pks_common::value::{CompactValue, Row};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// plan28 W8：把 chunk 中 Decimal 字段的 `Compact` 列升级为 typed `Decimal128`。
///
/// `schema_names`/`schema_types` 为表 schema 序（PaxTable.field_names/field_types）；
/// 投影列按字段名对齐 schema，不在 schema 中的投影列跳过（升级只认 Decimal，
/// 其余类型传什么都不触发）。已 typed/shared 的列在 [`ColumnarChunk::
/// upgrade_decimal_columns`] 内部幂等跳过。
fn upgrade_chunk_decimal_columns(
    chunks: &mut [pks_common::storage_backend::ColumnarChunk],
    schema_names: &[String],
    schema_types: &[pks_common::entity::FieldType],
) {
    for chunk in chunks.iter_mut() {
        let proj_types: Vec<pks_common::entity::FieldType> = chunk
            .field_names
            .iter()
            .map(|n| {
                schema_names
                    .iter()
                    .position(|s| s == n)
                    .and_then(|i| schema_types.get(i).cloned())
                    .unwrap_or(pks_common::entity::FieldType::I64)
            })
            .collect();
        chunk.upgrade_decimal_columns(&proj_types);
    }
}

impl PaxBackend {
    pub(crate) fn get__shell(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        // 先查 bitcask 热区（刚写入 + 未旋转的 sealed region）
        let hot = pks_common::storage_backend::StorageBackend::get(&self.bitcask, table, key)?;
        if let Some(row) = hot {
            // ref+TTL: touch 学习率（EWMA 频率更新 + TTL 刷新）
            self.hot_region.touch(table, key);
            self.touch_heat(table);
            return Ok(Some(row));
        }

        // miss 查 pax 列存（点查路径：key 所在块若被降级 Warm，先 force 回提再读）
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::TableNotFound(table.to_string()));
        };
        let mut t = table_arc.lock();
        if let Some(row) = t.get_with_promote(key) {
            // A6: 冷→热自动提升
            self.hot_region.register(table, key);
            return Ok(Some(Arc::new(row)));
        }
        Ok(None)
    }

    pub(crate) fn get_projected__shell(
        &self,
        table: &str,
        key: i64,
        projection: &[String],
    ) -> PksResult<Option<Arc<Row>>> {
        // 先查 bitcask 热区（行存：投影不省 I/O，但统一返回窄化 Row 以保持契约一致）。
        // projection 列名须为 row.field_names 子集；解析不到（或为空）则原样返回整行。
        let hot = pks_common::storage_backend::StorageBackend::get(&self.bitcask, table, key)?;
        if let Some(row) = hot {
            // ref+TTL: touch 学习率（与 get__shell 一致）
            self.hot_region.touch(table, key);
            self.touch_heat(table);
            return Ok(Some(project_row_arc(row, projection)));
        }

        // miss 查 pax 列存（投影窄化点查：key 所在块若被降级 Warm，先 force 回提再读）
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::TableNotFound(table.to_string()));
        };
        let mut t = table_arc.lock();
        if let Some(row) = t.get_with_promote_projected(key, projection) {
            // A6: 冷→热自动提升
            self.hot_region.register(table, key);
            return Ok(Some(Arc::new(row)));
        }
        Ok(None)
    }

    pub(crate) fn update_binary__shell(
        &self,
        table: &str,
        key: i64,
        updates: &[CompactValue],
    ) -> PksResult<()> {
        // 修复：先把 CompactValue 转成 HashMap，再写入 WAL（原代码写空 HashMap，崩溃恢复丢失更新）
        let values = compact_values_to_map(table, updates, &self.entity_graph_arc());
        self.wal_append(table, key, wal_codec::PaxWalOp::Update(values.clone()))
            .map_err(|e| PksError::DatabaseError(format!("WAL write failed: {}", e)))?;
        // 热区同步更新（P2x 修复：更新静默丢失）：insert_binary/insert_many_binary
        // 小批量把行写进 bitcask 且 get() bitcask 优先——不同步更新热区，热区行的
        // 更新永远读回旧值。仅当行仍在热区时同步（bitcask update 对 missing key
        // 会按"全 Null 基底 + 更新列"造出新行，无守卫反而制造部分行腐败）。
        if pks_common::storage_backend::StorageBackend::get(&self.bitcask, table, key)?.is_some() {
            pks_common::storage_backend::StorageBackend::update_binary(
                &self.bitcask,
                table,
                key,
                updates,
            )?;
        }
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::TableNotFound(table.to_string()));
        };
        let mut t = table_arc.lock();
        t.update_row(key, &values);
        // 投机列失效：update 是部分列更新（会造不完整行），预拼块作废该 key
        self.speculative_columns.invalidate(table, key);
        Ok(())
    }

    pub(crate) fn update__shell(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
    ) -> PksResult<()> {
        self.update_with_txn(table, key, values, None)
    }

    pub(crate) fn delete_binary__shell(&self, table: &str, key: i64) -> PksResult<()> {
        self.delete_with_txn(table, key, None)
    }

    pub(crate) fn scan__shell(&self, table: &str) -> PksResult<Vec<Row>> {
        let mut rows = self.do_scan(table)?;
        let hot_rows = self.scan_bitcask(table)?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        Self::merge_rows_by_key(&mut rows, hot_rows);
        Ok(rows)
    }

    pub(crate) fn scan_columns__shell(
        &self,
        table: &str,
        fields: &[String],
    ) -> PksResult<Vec<pks_common::storage_backend::ColumnarChunk>> {
        // 1. 热区投影行先行（需其 key 集合来剔除 pax 侧旧行）
        let hot_rows = self.scan_projected_bitcask(table, fields)?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        let hot_keys: std::collections::HashSet<i64> = hot_rows.iter().map(|r| r.key).collect();

        // 2. pax 列直出（promote_warm_blocks 与 do_scan 一致：先提升 evicted 块）
        self.promote_warm_blocks(table);
        let (pax_chunks, schema_names, schema_types) = {
            let Some(table_arc) = self.tables.get(table) else {
                return Err(PksError::TableNotFound(table.to_string()));
            };
            let t = table_arc.lock();
            (
                t.scan_columns(fields, &hot_keys),
                t.field_names.clone(),
                t.field_types.clone(),
            )
        };

        // 3. 热区行转列追加（覆盖语义已由第 2 步剔除保证）
        let mut chunks = pax_chunks;
        if !hot_rows.is_empty() {
            let field_names: Vec<String> = if fields.is_empty() {
                hot_rows
                    .first()
                    .map(|r| (*r.field_names).clone())
                    .unwrap_or_default()
            } else {
                fields.to_vec()
            };
            chunks.push(pks_common::storage_backend::ColumnarChunk::from_rows(
                hot_rows,
                &field_names,
            ));
        }
        // plan28 W8：Decimal 列 schema 感知升级——热区行/行缓冲尾块转列后
        // 停留在 Compact（字符串形态），与旋转块的 typed Decimal128 形态漂移；
        // 已 typed 的块列原样跳过（幂等）。
        upgrade_chunk_decimal_columns(&mut chunks, &schema_names, &schema_types);
        Ok(chunks)
    }

    pub(crate) fn scan_columns_pruned__shell(
        &self,
        table: &str,
        fields: &[String],
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
    ) -> PksResult<Vec<pks_common::storage_backend::ColumnarChunk>> {
        // 1. 热区投影行先行（需其 key 集合来剔除 pax 侧旧行）——与 scan_columns 一致
        let hot_rows = self.scan_projected_bitcask(table, fields)?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        let hot_keys: std::collections::HashSet<i64> = hot_rows.iter().map(|r| r.key).collect();

        // 2. pax 列直出（带剪枝）
        self.promote_warm_blocks(table);
        let (pax_chunks, schema_names, schema_types) = {
            let Some(table_arc) = self.tables.get(table) else {
                return Err(PksError::TableNotFound(table.to_string()));
            };
            let t = table_arc.lock();
            (
                t.scan_columns_pruned(fields, &hot_keys, hints),
                t.field_names.clone(),
                t.field_types.clone(),
            )
        };

        // 3. 热区行转列追加（无 zone map，不参与剪枝——FilterExec 兜底）
        let mut chunks = pax_chunks;
        if !hot_rows.is_empty() {
            let field_names: Vec<String> = if fields.is_empty() {
                hot_rows
                    .first()
                    .map(|r| (*r.field_names).clone())
                    .unwrap_or_default()
            } else {
                fields.to_vec()
            };
            chunks.push(pks_common::storage_backend::ColumnarChunk::from_rows(
                hot_rows,
                &field_names,
            ));
        }
        // plan28 W8：Decimal 列 schema 感知升级（与 scan_columns__shell 同口径）
        upgrade_chunk_decimal_columns(&mut chunks, &schema_names, &schema_types);
        Ok(chunks)
    }

    /// C-2（2026-10-21）：带 JSON 键 GIN 探测的列直出（eager 路径，lazy 流剪枝
    /// 的 eager 对应面）。
    ///
    /// 与 `scan_columns_pruned__shell` 同管线，差异：表锁临界区内对探测列
    /// **预建 posting**（`compute_gin`，随块可重建——eager 的 `scan_columns_impl`
    /// 持 `&self` 不可在块循环内建），再把 (列索引, 探测) 传给
    /// `scan_columns_pruned_with_gin` 做候选集行掩码。热区 buffer 行无 posting，
    /// 照旧全量追加（FilterExec 兜底）。探测列不在本表 → 丢弃该探测（保守多扫）。
    pub(crate) fn scan_columns_pruned_gin__shell(
        &self,
        table: &str,
        fields: &[String],
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
        gin_probes: &[pks_common::storage_backend::GinProbe],
    ) -> PksResult<Vec<pks_common::storage_backend::ColumnarChunk>> {
        // 1. 热区投影行先行（同 scan_columns_pruned__shell）
        let hot_rows = self.scan_projected_bitcask(table, fields)?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        let hot_keys: std::collections::HashSet<i64> = hot_rows.iter().map(|r| r.key).collect();

        // 2. pax 列直出（带剪枝 + GIN 预建）
        self.promote_warm_blocks(table);
        let (pax_chunks, schema_names, schema_types) = {
            let Some(table_arc) = self.tables.get(table) else {
                return Err(PksError::TableNotFound(table.to_string()));
            };
            let mut t = table_arc.lock();
            // 探测列名 → 列索引（表外列丢弃）；探测列 posting 预建（一次全块）
            let mut resolved: Vec<(usize, pks_common::storage_backend::GinProbe)> = Vec::new();
            for probe in gin_probes {
                if let Some(&ci) = t.field_index.get(&probe.column) {
                    for block in t.blocks.iter_mut() {
                        if let Some(col) = block.columns.get_mut(ci)
                            && col.gin.is_none()
                        {
                            col.compute_gin(&block.keys);
                        }
                    }
                    resolved.push((ci, probe.clone()));
                }
            }
            (
                t.scan_columns_pruned_with_gin(fields, &hot_keys, hints, &resolved),
                t.field_names.clone(),
                t.field_types.clone(),
            )
        };

        // 3. 热区行转列追加（无 posting，不参与 GIN 剪枝——FilterExec 兜底）
        let mut chunks = pax_chunks;
        if !hot_rows.is_empty() {
            let field_names: Vec<String> = if fields.is_empty() {
                hot_rows
                    .first()
                    .map(|r| (*r.field_names).clone())
                    .unwrap_or_default()
            } else {
                fields.to_vec()
            };
            chunks.push(pks_common::storage_backend::ColumnarChunk::from_rows(
                hot_rows,
                &field_names,
            ));
        }
        upgrade_chunk_decimal_columns(&mut chunks, &schema_names, &schema_types);
        Ok(chunks)
    }

    /// C-2（2026-10-21）：eager 路径带 JSON 键 GIN 探测的列直出（pub 门面）。
    ///
    /// scan_impl downcast `PaxBackend` 后直调（与 `lazy_chunk_stream` 同款
    /// 模式）；非 PaxBackend 存储走 trait `scan_columns_pruned` 原路径（探测
    /// 弃用，FilterExec 兜底）。
    pub fn scan_columns_pruned_with_gin(
        &self,
        table: &str,
        fields: &[String],
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
        gin_probes: &[pks_common::storage_backend::GinProbe],
    ) -> PksResult<Vec<pks_common::storage_backend::ColumnarChunk>> {
        self.scan_columns_pruned_gin__shell(table, fields, hints, gin_probes)
    }

    pub(crate) fn scan_keys_pruned__shell(
        &self,
        table: &str,
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
    ) -> PksResult<Vec<pks_common::storage_backend::ColumnarChunk>> {
        // 1. 热区键先行（其 key 集合用于剔除 pax 侧旧行）——与 scan_columns_pruned 一致
        let hot_rows = self.scan_projected_bitcask(table, &[])?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        let hot_keys: std::collections::HashSet<i64> = hot_rows.iter().map(|r| r.key).collect();

        // 2. pax 仅键扫描（带剪枝，零列接触）
        self.promote_warm_blocks(table);
        let mut chunks = {
            let Some(table_arc) = self.tables.get(table) else {
                return Err(PksError::TableNotFound(table.to_string()));
            };
            let t = table_arc.lock();
            t.scan_keys_pruned(&hot_keys, hints)
        };

        // 3. 热区键追加（覆盖语义已由第 2 步剔除保证）
        if !hot_rows.is_empty() {
            chunks.push(pks_common::storage_backend::ColumnarChunk {
                keys: hot_rows.iter().map(|r| r.key).collect(),
                columns: Vec::new(),
                field_names: Vec::new(),
            });
        }
        Ok(chunks)
    }

    pub(crate) fn scan_columns_iter__shell(
        &self,
        table: &str,
        fields: &[String],
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
    ) -> PksResult<(
        Box<dyn Iterator<Item = PksResult<pks_common::storage_backend::ColumnarChunk>> + Send>,
        usize,
    )> {
        match self.build_lazy_stream(table, fields, hints, false, &[])? {
            Some((stream, partitions)) => Ok((
                Box::new(crate::pax_backend::pax_lazy_stream::LazyChunkIter(stream)),
                partitions,
            )),
            None => <Self as pks_common::storage_backend::StorageBackend>::scan_columns_iter(
                self, table, fields, hints,
            ),
        }
    }

    pub(crate) fn has_lazy_scan__shell(&self, table: &str) -> bool {
        self.lazy_sources.contains_key(table)
    }

    pub(crate) fn scan_projected__shell(
        &self,
        table: &str,
        fields: &[String],
    ) -> PksResult<Vec<Row>> {
        let mut rows = self.do_scan_projected(table, fields)?;
        let hot_rows = self.scan_projected_bitcask(table, fields)?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        Self::merge_rows_by_key(&mut rows, hot_rows);
        Ok(rows)
    }

    pub(crate) fn scan_filtered__shell(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Vec<Row>> {
        let mut rows = self.do_scan_filtered(table, filters)?;
        let hot_rows = self.scan_filtered_bitcask(table, filters)?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        Self::merge_rows_by_key(&mut rows, hot_rows);
        Ok(rows)
    }

    pub(crate) fn scan_filtered_projected__shell(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        fields: &[String],
    ) -> PksResult<Vec<Row>> {
        // PAX 列存路径：过滤+投影一步到位（命中的行只组装投影列）
        let mut rows = self.do_scan_filtered_projected(table, filters, fields)?;
        // bitcask 热区：过滤后按投影列裁剪再 merge（修复前走全列 scan_filtered，
        // 热区行与 PAX 投影行列数错位——SELECT name 返回整行的根因）
        let hot_rows = self.scan_filtered_projected_bitcask(table, filters, fields)?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        Self::merge_rows_by_key(&mut rows, hot_rows);
        Ok(rows)
    }

    pub(crate) fn scan_raw__shell(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        let mut rows = self.do_scan_raw(table)?;
        let hot_rows = self.scan_raw_bitcask(table)?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        Self::merge_raw_by_key(&mut rows, hot_rows);
        Ok(rows)
    }

    pub(crate) fn scan_range__shell(
        &self,
        table: &str,
        start: i64,
        end: i64,
    ) -> PksResult<Vec<Row>> {
        let mut rows = self.do_scan_range(table, start, end)?;
        let hot_rows = self.scan_range_bitcask(table, start, end)?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        Self::merge_rows_by_key(&mut rows, hot_rows);
        Ok(rows)
    }

    pub(crate) fn count__shell(&self, table: &str) -> PksResult<u64> {
        // plan36 S2：lazy 表 O(1) 计数——idx 行数求和（stable）+ delta 表键数。
        // delta 键集 = key_index + 未旋转 buffer（与 eager count 同口径）。
        if let Some(src) = self.lazy_sources.get(table) {
            let delta = self
                .tables
                .get(table)
                .map(|t| {
                    let t = t.lock();
                    t.key_index.len() + t.buffer_compact.len() + t.buffer.len()
                })
                .unwrap_or(0);
            // delta 层行可能重写 stable 同 key（覆盖语义）→ 计数会偏大。
            // lazy 开库时 delta 恒空（无未 checkpoint 写入是物化器前置），
            // 开库后若有写入，此处保守取 max 保证不下漏。
            return Ok((src.total_rows() as usize).max(delta) as u64);
        }
        // Q1: 直接用 key_index.len()，跳过全表 scan + HashSet 去重
        if let Some(table_arc) = self.tables.get(table) {
            let t = table_arc.lock();
            // key_index 已含 blocks + buffer 已注册的 keys
            // 但 buffer/buffer_compact 未旋转的行不在 key_index 中，需补上
            let compact_unflushed = t.buffer_compact.len();
            let json_unflushed = t.buffer.len();
            let base = t.key_index.len() + compact_unflushed + json_unflushed;
            // 热区补偿（2026-09-17 R2 发现即修）：insert_binary/replace_binary
            // 直写 bitcask 热区，不进 PaxTable——原 Q1 公式漏计热区行（scan
            // 合并可见而 count 不可见，两写路径计数口径分裂；statistics/CBO
            // 拿到的行数低估热区数据）。热区空 = 二元通道未用 → 保持 O(1)
            // 快路径；非空才付精确键集并集的钱（热区行 × key_index O(1) 查
            // + 未旋转 buffer 线性扫——buffer < BLOCK_SIZE 有界）。
            // 键冲突去重：热区键若已属 pax（key_index/buffer）不重复计数
            // （scan 的 merge_rows_by_key 同语义：同键一行）。
            let hot = self.scan_bitcask(table).unwrap_or_default();
            if hot.is_empty() {
                return Ok(base as u64);
            }
            let in_unflushed = |k: i64| {
                t.buffer.iter().any(|(bk, _)| *bk == k)
                    || t.buffer_compact.iter().any(|(bk, _)| *bk == k)
            };
            let hot_extra = hot
                .iter()
                .filter(|r| t.key_index.get(r.key).is_none() && !in_unflushed(r.key))
                .count();
            return Ok((base + hot_extra) as u64);
        }
        // 表不在 pax_tables，回退 bitcask
        let hot_rows = self.scan_bitcask(table)?;
        Ok(hot_rows.len() as u64)
    }
}

/// 将整行 `Arc<Row>` 投影到 `projection` 列出的列（列名须为其 field_names 子集）。
/// 投影列解析不到（或为空）时原样返回整行。供 `get_projected__shell` 热区路径复用。
fn project_row_arc(row: Arc<Row>, projection: &[String]) -> Arc<Row> {
    let mut col_indices: Vec<usize> = Vec::with_capacity(projection.len());
    let mut proj_fields: Vec<String> = Vec::with_capacity(projection.len());
    for name in projection {
        if let Some(idx) = row.field_names.iter().position(|f| f == name) {
            col_indices.push(idx);
            proj_fields.push(name.clone());
        }
    }
    if col_indices.is_empty() {
        return row;
    }
    let mut values = smallvec::SmallVec::with_capacity(col_indices.len());
    for idx in col_indices {
        let cv = row.values.get(idx).cloned().unwrap_or(CompactValue::Null);
        values.push(cv);
    }
    Arc::new(Row {
        key: row.key,
        field_names: Arc::new(proj_fields),
        values,
        system_values: row.system_values.clone(),
    })
}
