//! 列扫描面（自 scan_impl.rs 1:1 下沉）：scan_columns / pruned / keys_pruned / impl 主链。

pub(super) use super::PaxTable;
use super::*;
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
        self.scan_columns_impl(fields, exclude_keys, &Default::default(), &[])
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
        self.scan_columns_impl(fields, exclude_keys, hints, &[])
    }

    /// C-2（2026-10-21）：带 JSON 键 GIN 探测的列直出（eager 路径）。
    ///
    /// 语义与 lazy 流剪枝一致：探测列的 posting 须由调用方**预建**（本方法持
    /// `&self` 不可变——`scan_columns_pruned__shell` 在表锁临界区内对探测列
    /// `compute_gin` 后传入），逐块 `candidate_set` 得候选 PK 集 = **必要条件**
    /// 行掩码（不候选必假可剪，候选行 FilterExec 兜底终判）；交集空整块跳过。
    pub fn scan_columns_pruned_with_gin(
        &self,
        fields: &[String],
        exclude_keys: &std::collections::HashSet<i64>,
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
        gin_probes: &[(usize, pks_common::storage_backend::GinProbe)],
    ) -> Vec<pks_common::storage_backend::ColumnarChunk> {
        self.scan_columns_impl(fields, exclude_keys, hints, gin_probes)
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
            // plan61 P0.3-② 块内二分（键面同款）：PK hint × sorted 块行区间收窄
            let pk_range = self.pk_row_range_of(block, hints);
            if pk_range == Some((0, 0)) {
                continue;
            }
            let keys: Vec<i64> = {
                let range_iter: Box<dyn Iterator<Item = usize>> = match pk_range {
                    Some((lo, hi)) => Box::new(lo..hi),
                    None => Box::new(0..block.row_count),
                };
                range_iter
                    .filter(|&o| {
                        !block.deleted.get(o).copied().unwrap_or(true)
                            && !exclude_keys.contains(&block.keys[o])
                    })
                    .map(|o| block.keys[o])
                    .collect()
            };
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

    /// plan61 P0.3-②：sorted 块的 PK hint 行区间收窄。
    ///
    /// 判据齐备（主键字段有数值 hint + 块 `sorted_by_pk`）时用 `partition_point`
    /// 在块 keys 上二分出 `[lo, hi)` 行区间；任何不齐备（无 PK / hint 非数值 /
    /// 块无序）返回 `None` = 全块扫描（保守多扫不算错，漏扫才是错）。
    /// 区间语义与 zone_overlaps_hint 同源：Inclusive/Exclusive 端点精确处理。
    /// bitcask SortedFieldIndex 的 partition_point 两级模式（第一级）在此同款。
    pub(crate) fn pk_row_range_of(
        &self,
        block: &crate::pax_backend::pax_blocks::PaxBlock,
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
    ) -> Option<(usize, usize)> {
        use pks_common::storage_backend::{NumericOrStr, RangeBound};
        if !block.sorted_by_pk || block.row_count == 0 {
            return None;
        }
        let pk_name = self.pk_field_name.as_ref()?;
        let hint = hints.get(pk_name)?;
        let bound_to_i64 = |b: &RangeBound| -> Option<i64> {
            match b {
                RangeBound::Inclusive(v) | RangeBound::Exclusive(v) => match v {
                    NumericOrStr::I64(i) => Some(*i),
                    NumericOrStr::U64(u) => i64::try_from(*u).ok(),
                    NumericOrStr::F64(f) if f.fract() == 0.0 && f.is_finite() => {
                        Some(*f as i64)
                    }
                    // 小数 F64/Decimal 对整型 keys：Inclusive 端点保守取整收窄
                    // （floor(low)/ceil(high) 外扩一格语义在调用侧处理，此处
                    // 精确返回 None 退全块——窄化收益不值得引入取整边界 bug 面）
                    _ => None,
                },
            }
        };
        // F64 小数端点的 Inclusive 收窄需 ceil/floor——为关死边界 bug 面，
        // 仅整数域启用（判据见上）；数值族其余（U64 超 i64 / Decimal）同理保守。
        let lo = match &hint.low {
            None => 0usize,
            Some(b @ RangeBound::Inclusive(_)) => {
                let v = bound_to_i64(b)?;
                // keys 非降 ⇒ 首个 >= v 的位置
                block.keys.partition_point(|&k| k < v)
            }
            Some(b @ RangeBound::Exclusive(_)) => {
                let v = bound_to_i64(b)?;
                // 首个 > v 的位置
                block.keys.partition_point(|&k| k <= v)
            }
        };
        let hi = match &hint.high {
            None => block.row_count,
            Some(b @ RangeBound::Inclusive(_)) => {
                let v = bound_to_i64(b)?;
                // 首个 > v 的位置（含 v 的行都保留）
                block.keys.partition_point(|&k| k <= v)
            }
            Some(b @ RangeBound::Exclusive(_)) => {
                let v = bound_to_i64(b)?;
                // 首个 >= v 的位置（含 v 的行排除）
                block.keys.partition_point(|&k| k < v)
            }
        };
        if lo >= hi {
            // 区间空：块内无行命中（块级 zone 剪枝漏掉时由这里兜住整跳）
            return Some((0, 0));
        }
        Some((lo, hi))
    }

    /// 扫描主路径：blocks/buffer/buffer_compact 三级数据源的列装配，
    /// 复杂度来自 typed/Compact 双编码路径的分支，属扫描热路径。
    #[allow(clippy::cognitive_complexity)]
    pub(crate) fn scan_columns_impl(
        &self,
        fields: &[String],
        exclude_keys: &std::collections::HashSet<i64>,
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
        gin_probes: &[(usize, pks_common::storage_backend::GinProbe)],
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
                        .is_some_and(|zm| !crate::pax_backend::utils::zone_overlaps_hint(zm, h))
                }) {
                    crate::pax_backend::utils::zone_map_record_skip();
                    continue;
                }
            }
            // C-2（2026-10-21）：块级 GIN 候选集（eager 路径）。探测列 posting
            // 由 shell 在表锁内预建（本方法 &self 只读）；多探测合取合并，
            // 候选集 = 必要条件行掩码（不候选必假可剪，候选行 FilterExec 兜底
            // 终判）。任一探测列 posting 缺位 → 放弃本块剪枝（保守多扫）。
            let gin_keep: Option<std::collections::HashSet<i64>> = if gin_probes.is_empty() {
                None
            } else {
                let mut keep: Option<std::collections::HashSet<i64>> = None;
                let mut abandon = false;
                for (ci, probe) in gin_probes {
                    let set = match block.columns.get(*ci).and_then(|c| c.gin.as_ref()) {
                        Some(g) => g.candidate_set(&probe.keys, probe.all),
                        None => {
                            abandon = true;
                            break;
                        }
                    };
                    keep = match (keep, set) {
                        (None, s) => s,
                        (Some(mut acc), Some(s)) => {
                            acc.retain(|pk| s.contains(pk));
                            Some(acc)
                        }
                        (acc, None) => acc,
                    };
                    if keep.as_ref().is_some_and(|s| s.is_empty()) {
                        break;
                    }
                }
                if abandon { None } else { keep }
            };
            // C-2 候选率仪表（eager 路径）：与 lazy 同口径——只计 GIN 必要条件，
            // 放弃剪枝（posting 缺位）的块不计候选也不计剪掉。
            if let Some(set) = gin_keep.as_ref() {
                let cand = block.keys.len() as u64;
                crate::pax_backend::utils::gin_prune_record(
                    cand,
                    cand.saturating_sub(set.len() as u64),
                );
            }
            if gin_keep.as_ref().is_some_and(|s| s.is_empty()) {
                continue; // 零候选：整块跳过
            }
            // plan32 G2 干净块快路径：无删除标记 + 无热区覆盖 + 列已 finalize 时
            // 跳过逐行 live-index gather，整块列 buffer 以 Arc 共享直出（列零拷贝；
            // nulls 位图同享，null 语义由消费侧 validity 承载，plan32 审查修订）。
            // null 不影响共享；脏块（有删除/热区覆盖/未 finalize 列）照旧 gather。
            // data.len()==row_count 守卫：gather 对短列有 .get(o).unwrap_or 兜底，
            // 共享无兜底——长度不齐的罕见块必须回退 gather 保逐值等价。
            // C-2：gin_keep 在场时禁用共享直出（共享 = 全块行，与候选子集矛盾）
            // → 统一走逐行 gather 路径做候选过滤。
            let block_clean = gin_keep.is_none()
                && !hot_blocks.contains(&block_idx)
                && !block.deleted.iter().any(|&d| d)
                && block.columns.iter().all(|c| {
                    c.pending.is_empty()
                        && c.data.len() == block.row_count
                        && c.null_bitmap.len() == block.row_count
                });
            // plan61 P0.3-② 块内二分：PK hint × sorted 块 → 行区间收窄。
            // 区间空 = 整块跳过（zone 剪枝漏网兜底）；None = 判据不齐退全块。
            let pk_range = self.pk_row_range_of(block, hints);
            if pk_range == Some((0, 0)) {
                continue;
            }
            if block_clean && !block.columns.is_empty() && block.row_count > 0 {
                // 行区间收窄时禁用整列共享（共享 = 全块行，与区间子集矛盾），
                // 统一走逐区间 gather——语义正确优先于零拷贝。
                let keys = match pk_range {
                    Some((lo, hi)) => block.keys[lo..hi].to_vec(),
                    None => block.keys.clone(),
                };
                let all_rows: Vec<usize> = match pk_range {
                    Some((lo, hi)) => (lo..hi).collect(),
                    None => (0..block.row_count).collect(),
                };
                let mut columns: Vec<ChunkColumn> = Vec::with_capacity(col_indices.len());
                for &col_idx in &col_indices {
                    if col_idx >= block.columns.len() {
                        // 投影列不在本块：全 Null（语义与 gather 路径一致）
                        columns.push(ChunkColumn::Compact(vec![
                            CompactValue::Null;
                            all_rows.len()
                        ]));
                        continue;
                    }
                    let cb = &block.columns[col_idx];
                    match if pk_range.is_some() { None } else { shared_chunk_column(cb) } {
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
            let live: Vec<usize> = {
                let base: Box<dyn Iterator<Item = usize>> = match pk_range {
                    Some((lo, hi)) => Box::new(lo..hi),
                    None => Box::new(0..block.row_count),
                };
                base.filter(|&o| {
                    !block.deleted.get(o).copied().unwrap_or(true)
                        && !exclude_keys.contains(&block.keys[o])
                        // C-2：GIN 候选集必要条件掩码（None = 无探测恒过）
                        && gin_keep.as_ref().is_none_or(|s| s.contains(&block.keys[o]))
                })
                .collect()
            };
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

             system_values: std::collections::HashMap::new(),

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

             system_values: std::collections::HashMap::new(),

             });
        }
        tail_rows
    }
}
