//! 列扫描面（自 scan_impl.rs 1:1 下沉）：scan_columns / pruned / keys_pruned / impl 主链。

use super::*;
pub(super) use super::PaxTable;
impl super::PaxTable {

    /// 列直出扫描（P0 改造）：blocks 直接产出投影列块（零行组装），行格式缓冲区转列追加。
    ///
    /// 与 `scan_all`/`scan_projected` 的等价性：live 行集合一致（deleted 位图过滤），
    /// 仅输出格式不同。`exclude_keys` 为 bitcask 热区已有 key（热区版本更新，
    /// pax 侧跳过——去重语义与 `PaxBackend::merge_rows_by_key` 一致，由调用方传入）。
    ///
    /// fields 为空 = 全列（表 schema 序）；fields 中不在表的列输出 Null（与
    /// scan_projected 的缓冲区语义一致）。
    ///
    /// 性能：每列对 backing `TypedColumn` 做一次 match，整列批量 gather——
    /// 整数/浮点/布尔列为纯 typed Vec 拷贝，字符串列为单缓冲+offsets 追加，
    /// 消除逐值 `CompactValue` 枚举分派（B6 批量转换，等价性由回归测试锁定）。
    pub fn scan_columns(
        &self,
        fields: &[String],
        exclude_keys: &std::collections::HashSet<i64>,
    ) -> Vec<pks_common::storage_backend::ColumnarChunk> {
        self.scan_columns_impl(fields, exclude_keys, &Default::default())
    }

    /// plan30：带块级剪枝提示的列直出。
    ///
    /// hints 只用于跳块（zone map 与区间交空 → 整块不 gather），不做任何值过滤
    /// ——过滤权威在 DataFusion FilterExec。hint 列不在本表 / 无 zone map / 类型
    /// 拿不准一律放行（保守多扫不算错）。热区 buffer 尾块无 zone map，恒全量。
    pub fn scan_columns_pruned(
        &self,
        fields: &[String],
        exclude_keys: &std::collections::HashSet<i64>,
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
    ) -> Vec<pks_common::storage_backend::ColumnarChunk> {
        self.scan_columns_impl(fields, exclude_keys, hints)
    }

    /// plan32 W2.5：仅键扫描——空投影（count(*) 等无列聚合）不需要任何数据列。
    ///
    /// 剪枝（zone map × hint 交空跳块）/删除/热区覆盖过滤语义与
    /// `scan_columns_impl` 一致（判定逐字相同），但完全不触碰列数据——
    /// 无 gather、无共享判定、无缓冲行组装，只收集存活行键。
    /// 返回 chunk 的 columns/field_names 恒空，行数由 keys 携带
    /// （消费侧 PksScanExec 0 列分支只读 num_rows）。
    pub fn scan_keys_pruned(
        &self,
        exclude_keys: &std::collections::HashSet<i64>,
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
    ) -> Vec<pks_common::storage_backend::ColumnarChunk> {
        // 预解析 hint → 列索引（与 scan_columns_impl 同规则：列不在表 = 恒放行）
        let pruned_hints: Vec<(usize, &pks_common::storage_backend::RangeHint)> = hints
            .iter()
            .filter_map(|(name, h)| self.field_index.get(name).map(|&i| (i, h)))
            .collect();

        let mut chunks: Vec<pks_common::storage_backend::ColumnarChunk> = Vec::new();
        for block in &self.blocks {
            // 块剪枝判定与 scan_columns_impl 逐字一致（AND 语义，无 zone map 恒放行）
            if !pruned_hints.is_empty()
                && pruned_hints.iter().any(|(col_idx, h)| {
                    block
                        .columns
                        .get(*col_idx)
                        .and_then(|c| c.zone_map.as_ref())
                        .is_some_and(|zm| !crate::pax_backend::utils::zone_overlaps_hint(zm, h))
                })
            {
                continue;
            }
            let keys: Vec<i64> = (0..block.row_count)
                .filter(|&o| {
                    !block.deleted.get(o).copied().unwrap_or(true)
                        && !exclude_keys.contains(&block.keys[o])
                })
                .map(|o| block.keys[o])
                .collect();
            if keys.is_empty() {
                continue;
            }
            chunks.push(pks_common::storage_backend::ColumnarChunk {
                keys,
                columns: Vec::new(),
                field_names: Vec::new(),
            });
        }

        // 行格式缓冲区尾行（少量未旋转行）：只取键，不组装投影行
        let tail_keys = self.tail_keys_from_buffers(exclude_keys);
        if !tail_keys.is_empty() {
            chunks.push(pks_common::storage_backend::ColumnarChunk {
                keys: tail_keys,
                columns: Vec::new(),
                field_names: Vec::new(),
            });
        }
        chunks
    }

    /// scan_keys_pruned 的缓冲区部分：buffer/buffer_compact 中未被热区覆盖的键。
    pub(crate) fn tail_keys_from_buffers(
        &self,
        exclude_keys: &std::collections::HashSet<i64>,
    ) -> Vec<i64> {
        self.buffer
            .iter()
            .map(|(k, _)| *k)
            .chain(self.buffer_compact.iter().map(|(k, _)| *k))
            .filter(|k| !exclude_keys.contains(k))
            .collect()
    }

    /// 扫描主路径：blocks/buffer/buffer_compact 三级数据源的列装配，
    /// 复杂度来自 typed/Compact 双编码路径的分支，属扫描热路径。
    #[allow(clippy::cognitive_complexity)]
    pub(crate) fn scan_columns_impl(
        &self,
        fields: &[String],
        exclude_keys: &std::collections::HashSet<i64>,
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
    ) -> Vec<pks_common::storage_backend::ColumnarChunk> {
        use pks_common::storage_backend::ChunkColumn;

        let (proj_fields, col_indices): (Vec<String>, Vec<usize>) = if fields.is_empty() {
            (
                self.field_names.clone(),
                (0..self.field_names.len()).collect(),
            )
        } else {
            (
                fields.to_vec(),
                fields
                    .iter()
                    .map(|f| self.field_index.get(f).copied().unwrap_or(usize::MAX))
                    .collect(),
            )
        };

        // 预解析 hint → 列索引（块循环外一次；列不在表 = 恒放行，不进判定集）
        let pruned_hints: Vec<(usize, &pks_common::storage_backend::RangeHint)> = hints
            .iter()
            .filter_map(|(name, h)| self.field_index.get(name).map(|&i| (i, h)))
            .collect();

        let mut chunks: Vec<pks_common::storage_backend::ColumnarChunk> = Vec::new();

        // 1. 已旋转列块：按列 typed 批量 gather（主收益路径——不经行组装）
        // plan32：热区覆盖键 → 块索引一次性映射（O(m)，块循环外；key_index 只
        // 登记已旋转块，热区 buffer 行不入索引——映射只用于判定块干净性，语义精确）
        let hot_blocks: std::collections::HashSet<usize> = if exclude_keys.is_empty() {
            std::collections::HashSet::new()
        } else {
            exclude_keys
                .iter()
                .filter_map(|k| self.key_index.get(*k).map(|(bidx, _)| bidx))
                .collect()
        };

        for (block_idx, block) in self.blocks.iter().enumerate() {
            // plan30 块剪枝：任一 hinted 列 zone map 与区间交空 → 跳块（AND 语义，
            // 与 FilterExec 多条件 AND 一致；无 zone map 的 hinted 列恒放行）
            // BATCH-15 七期：RangeHint 剪枝接入 zone 计数器（此前只有 DSQP
            // eq 路径的 block_may_match 计数，bench 显示 zone 0/0 是埋点缺失
            // 不是没剪枝——两处口径对齐后 bench 可量化剪枝率）
            if !pruned_hints.is_empty() {
                crate::pax_backend::utils::zone_map_record_check();
                if pruned_hints.iter().any(|(col_idx, h)| {
                    block
                        .columns
                        .get(*col_idx)
                        .and_then(|c| c.zone_map.as_ref())
                        .is_some_and(|zm| {
                            !crate::pax_backend::utils::zone_overlaps_hint(
                                zm,
                                h,
                            )
                        })
                }) {
                    crate::pax_backend::utils::zone_map_record_skip();
                    continue;
                }
            }
            // plan32 G2 干净块快路径：无删除标记 + 无热区覆盖 + 列已 finalize 时
            // 跳过逐行 live-index gather，整块列 buffer 以 Arc 共享直出（列零拷贝；
            // nulls 位图同享，null 语义由消费侧 validity 承载，plan32 审查修订）。
            // null 不影响共享；脏块（有删除/热区覆盖/未 finalize 列）照旧 gather。
            // data.len()==row_count 守卫：gather 对短列有 .get(o).unwrap_or 兜底，
            // 共享无兜底——长度不齐的罕见块必须回退 gather 保逐值等价。
            let block_clean = !hot_blocks.contains(&block_idx)
                && !block.deleted.iter().any(|&d| d)
                && block.columns.iter().all(|c| {
                    c.pending.is_empty()
                        && c.data.len() == block.row_count
                        && c.null_bitmap.len() == block.row_count
                });
            if block_clean && !block.columns.is_empty() && block.row_count > 0 {
                let keys = block.keys.clone();
                let mut columns: Vec<ChunkColumn> = Vec::with_capacity(col_indices.len());
                let all_rows: Vec<usize> = (0..block.row_count).collect();
                for &col_idx in &col_indices {
                    if col_idx >= block.columns.len() {
                        // 投影列不在本块：全 Null（语义与 gather 路径一致）
                        columns.push(ChunkColumn::Compact(vec![
                            CompactValue::Null;
                            block.row_count
                        ]));
                        continue;
                    }
                    let cb = &block.columns[col_idx];
                    match shared_chunk_column(cb) {
                        Some(col) => columns.push(col),
                        // backing 不在共享集（窄整数/I4/Json/Uuid/…）：该列回退
                        // 逐行 gather（live = 全行恒等序列），块内其余列仍共享
                        None => columns.push(gather_typed_column(
                            cb,
                            &all_rows,
                            &self.field_types,
                            col_idx,
                        )),
                    }
                }
                chunks.push(pks_common::storage_backend::ColumnarChunk {
                    keys,
                    columns,
                    field_names: proj_fields.clone(),
                });
                continue;
            }
            let live: Vec<usize> = (0..block.row_count)
                .filter(|&o| {
                    !block.deleted.get(o).copied().unwrap_or(true)
                        && !exclude_keys.contains(&block.keys[o])
                })
                .collect();
            if live.is_empty() {
                continue;
            }
            let n = live.len();
            let keys: Vec<i64> = live.iter().map(|&o| block.keys[o]).collect();
            let mut columns: Vec<ChunkColumn> = Vec::with_capacity(col_indices.len());
            for &col_idx in &col_indices {
                if col_idx < block.columns.len() {
                    columns.push(gather_typed_column(
                        &block.columns[col_idx],
                        &live,
                        &self.field_types,
                        col_idx,
                    ));
                } else {
                    // 投影列不在本块：全 Null（语义与旧逐值路径一致）
                    columns.push(ChunkColumn::Compact(vec![CompactValue::Null; n]));
                }
            }
            chunks.push(pks_common::storage_backend::ColumnarChunk {
                keys,
                columns,
                field_names: proj_fields.clone(),
            });
        }

        // 2. 行格式缓冲区（少量未旋转行）：组装成投影行后转列，追加为尾块
        let tail_rows = self.tail_rows_from_buffers(&proj_fields, exclude_keys);
        if !tail_rows.is_empty() {
            chunks.push(pks_common::storage_backend::ColumnarChunk::from_rows(
                tail_rows,
                &proj_fields,
            ));
        }

        chunks
    }

    /// scan_columns 的缓冲区部分：buffer/buffer_compact 中未被热区覆盖的行
    /// 组装为投影行。Row.values 按投影序填充，field_names 必须同为投影序——
    /// from_rows 按 field_names position 取值，两序列错位会把子集投影读成全 Null。
    pub(crate) fn tail_rows_from_buffers(
        &self,
        proj_fields: &[String],
        exclude_keys: &std::collections::HashSet<i64>,
    ) -> Vec<Row> {
        let proj_names_arc = std::sync::Arc::new(proj_fields.to_vec());
        let mut tail_rows: Vec<Row> = Vec::new();
        for (key, vals) in &self.buffer {
            if exclude_keys.contains(key) {
                continue;
            }
            let mut values = smallvec::smallvec![];
            for f in proj_fields {
                let cv = match self.field_index.get(f) {
                    Some(&idx) => vals
                        .get(idx)
                        .map(|v| CompactValue::from_json_value(v.clone()))
                        .unwrap_or(CompactValue::Null),
                    None => CompactValue::Null,
                };
                values.push(cv);
            }
            tail_rows.push(Row {
                key: *key,
                field_names: Arc::clone(&proj_names_arc),
                values,
            });
        }
        for (key, cvs) in &self.buffer_compact {
            if exclude_keys.contains(key) {
                continue;
            }
            let mut values = smallvec::smallvec![];
            for f in proj_fields {
                let cv = match self.field_index.get(f) {
                    Some(&idx) => cvs.get(idx).cloned().unwrap_or(CompactValue::Null),
                    None => CompactValue::Null,
                };
                values.push(cv);
            }
            tail_rows.push(Row {
                key: *key,
                field_names: Arc::clone(&proj_names_arc),
                values,
            });
        }
        tail_rows
    }
}
