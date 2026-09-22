//! PaxTable 扫描方法
//!
//! 全扫描、投影扫描、过滤扫描（scan_filtered 的子函数见 pax_scan_filter.rs）

use crate::pax_parallel::{
    adaptive_threshold, parallel_scan_blocks, parallel_scan_filtered_blocks,
};
use pks_common::value::{CompactValue, Row};
use pks_common::entity::FieldType;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

impl super::PaxTable {
    /// plan28：Decimal 列的 buffer 行形态归一。
    ///
    /// 背景：block 旋转后行路径经 `typed_get_compact` 产出 `Decimal128` 变体，
    /// 而 buffer（未旋转）行是 JSON/CompactValue 的字符串或数字形态——同一列
    /// 两种形态会让 `$gt`/聚合/排序在攒批旋转前后语义漂移。此方法按 schema
    /// 把 Decimal 列统一为 `CompactValue::Decimal128`（脏值保持原样：写入侧
    /// 已置 null，此处不重复判脏）。
    pub(super) fn decimal_col_scales(&self) -> Vec<(usize, u8)> {
        self.field_types
            .iter()
            .enumerate()
            .filter_map(|(i, ft)| match ft {
                FieldType::Decimal { scale, .. } => Some((i, *scale)),
                _ => None,
            })
            .collect()
    }

    /// F64 列下标（字符串→数值归一目标列，2026-09-13 DuckDB infinity_test）。
    pub(super) fn f64_col_indexes(&self) -> Vec<usize> {
        self.field_types
            .iter()
            .enumerate()
            .filter(|(_, ft)| **ft == FieldType::F64)
            .map(|(i, _)| i)
            .collect()
    }

    /// 就地归一 F64 列的字符串值（含 ±inf，2026-09-13）：`INSERT INTO floats
    /// VALUES ('INF')` 的字符串无法在 JSON buffer 中数值化（serde_json 不承载
    /// 非有限浮点），读回时按列类型把合法 f64 文本直转 CompactValue::F64——
    /// "INF"/"inf"/"-INF"/"1.5" 均合法（Rust parse 原生支持 inf 形态）。
    /// 非 f64 文本保留原字符串（宽松口径，与 as_f64 §7.1 一致）。
    pub(super) fn normalize_f64_string_row(f64_cols: &[usize], row: &mut Row) {
        for &idx in f64_cols {
            let Some(cv) = row.values.get_mut(idx) else {
                continue;
            };
            match cv {
                CompactValue::SmallStr(_) | CompactValue::String(_) => {
                    if let Some(f) = cv.as_str().and_then(|s| s.parse::<f64>().ok()) {
                        *cv = CompactValue::F64(f);
                    }
                }
                _ => {}
            }
        }
    }

    /// 就地归一一行（dec_cols 来自 `decimal_col_scales`）
    pub(super) fn normalize_decimal_row(dec_cols: &[(usize, u8)], row: &mut Row) {
        for &(idx, scale) in dec_cols {
            let Some(cv) = row.values.get_mut(idx) else {
                continue;
            };
            match cv {
                CompactValue::Null | CompactValue::Decimal128(..) => {}
                CompactValue::I64(v) => {
                    // INSERT 数字字面量被 serde_json 物化为 i64（如 250 = 250.00@2）
                    *cv = CompactValue::Decimal128(*v as i128, scale);
                }
                CompactValue::U64(v) => {
                    *cv = CompactValue::Decimal128(*v as i128, scale);
                }
                CompactValue::F64(v) => {
                    // 近似：f64 → scale 位定点（INSERT JSON number 小数形态）
                    *cv = CompactValue::Decimal128((*v * 10_f64.powi(scale as i32)) as i128, scale);
                }
                other => {
                    if let Some(v) = other
                        .as_str()
                        .and_then(|s| {
                            pks_common::decimal::parse_decimal_to_i128(s, scale)
                        })
                    {
                        *other = CompactValue::Decimal128(v, scale);
                    }
                }
            }
        }
    }

    /// 全扫描 — 自适应并行
    ///
    /// evicted 空壳块防御：扫描入口（backend scan* 路径）已通过
    /// promote_warm_blocks(force) 回提，此处空壳块理论不可达。
    /// 若到达（防御失效/新代码绕过回提），跳过并 error 记账——
    /// 跳过即丢行，必须响亮暴露而非 panic（panic 曾是 2026-08-20 的表现）。
    pub fn scan_all(&self) -> Vec<Row> {
        let threshold = adaptive_threshold();

        let mut rows = if self.blocks.len() >= threshold {
            parallel_scan_blocks(self.blocks.len(), |i| {
                let b = &self.blocks[i];
                if b.evicted {
                    tracing::error!(
                        block = i,
                        table = %self.table_name,
                        "scan_all hit an evicted shell block (re-fetch missing) — rows of that block skipped, data incomplete!"
                    );
                    return Vec::new();
                }
                b.scan_rows(&self.field_names)
            })
        } else {
            let mut r = Vec::with_capacity(self.total_rows);
            for (i, block) in self.blocks.iter().enumerate() {
                if block.evicted {
                    tracing::error!(
                        block = i,
                        table = %self.table_name,
                        "scan_all hit an evicted shell block (re-fetch missing) — rows of that block skipped, data incomplete!"
                    );
                    continue;
                }
                r.extend(block.scan_rows(&self.field_names));
            }
            r
        };

        // 扫描缓冲区（Vec<Value> 按 schema 序，零 hash）；
        // Decimal 列归一（与 block 旋转后形态对齐，过滤/聚合/排序语义稳定）
        let dec_cols = self.decimal_col_scales();
        let f64_cols = self.f64_col_indexes();
        for (key, values) in &self.buffer {
            let mut row = super::utils::vec_values_to_row(
                *key,
                values,
                &self.field_names,
            );
            Self::normalize_decimal_row(&dec_cols, &mut row);
            Self::normalize_f64_string_row(&f64_cols, &mut row);
            rows.push(row);
        }

        // 扫描 buffer_compact（CompactValue 二进制路径，DSQP 协议写入未旋转的行）
        let field_names_arc = &self.field_names_arc;
        for (key, cvs) in &self.buffer_compact {
            let mut row = super::utils::compact_slice_to_row(
                *key,
                cvs,
                field_names_arc,
            );
            Self::normalize_decimal_row(&dec_cols, &mut row);
            rows.push(row);
        }

        rows
    }

    /// 投影扫描 — B76: 自适应并行（与 scan_all 一致）
    pub fn scan_projected(&self, fields: &[String]) -> Vec<Row> {
        if fields.is_empty() {
            return self.scan_all();
        }

        // Q3: fields Arc 缓存一次，所有行复用（替代每行 Arc::new(fields.to_vec())）
        let field_names_arc: Arc<Vec<String>> = Arc::new(fields.to_vec());

        let col_indices: Vec<usize> = fields
            .iter()
            .filter_map(|f| self.field_index.get(f).copied())
            .collect();

        // B76: 使用与 scan_all 一致的自适应并行扫描（含 evicted 空壳块防御）
        let threshold = adaptive_threshold();
        let mut rows = if self.blocks.len() >= threshold {
            parallel_scan_blocks(self.blocks.len(), |i| {
                let b = &self.blocks[i];
                if b.evicted {
                    tracing::error!(
                        block = i,
                        table = %self.table_name,
                        "scan_projected hit an evicted shell block (re-fetch missing) — rows of that block skipped, data incomplete!"
                    );
                    return Vec::new();
                }
                b.scan_rows_projected(&col_indices, fields)
            })
        } else {
            let mut r = Vec::with_capacity(self.total_rows);
            for (i, block) in self.blocks.iter().enumerate() {
                if block.evicted {
                    tracing::error!(
                        block = i,
                        table = %self.table_name,
                        "scan_projected hit an evicted shell block (re-fetch missing) — rows of that block skipped, data incomplete!"
                    );
                    continue;
                }
                r.extend(block.scan_rows_projected(&col_indices, fields));
            }
            r
        };

        // 缓冲区投影（Vec<Value> 按 schema 序 + CompactValue 二进制路径）
        rows.extend(self.projected_rows_from_buffers(fields, &field_names_arc));

        rows
    }

    /// 投影扫描的缓冲区部分：buffer（JSON 路径）+ buffer_compact（二进制路径）
    /// 按投影字段组装（field_index 零 hash；缺失字段输出 Null）。
    fn projected_rows_from_buffers(
        &self,
        fields: &[String],
        field_names_arc: &Arc<Vec<String>>,
    ) -> Vec<Row> {
        // plan28：投影行的 Decimal 归一按 schema 列号 → 投影列号映射
        let dec_cols: Vec<(usize, u8)> = self
            .decimal_col_scales()
            .into_iter()
            .filter_map(|(idx, scale)| {
                fields
                    .iter()
                    .position(|f| self.field_index.get(f) == Some(&idx))
                    .map(|p| (p, scale))
            })
            .collect();
        let mut rows = Vec::new();
        for (key, vals) in &self.buffer {
            let mut values = smallvec::smallvec![];
            for f in fields {
                let cv = match self.field_index.get(f) {
                    Some(&idx) => vals
                        .get(idx)
                        .map(|v| CompactValue::from_json_value(v.clone()))
                        .unwrap_or(CompactValue::Null),
                    None => CompactValue::Null,
                };
                values.push(cv);
            }
            let mut row = Row {
                key: *key,
                field_names: Arc::clone(field_names_arc),
                values,
            };
            Self::normalize_decimal_row(&dec_cols, &mut row);
            rows.push(row);
        }
        for (key, cvs) in &self.buffer_compact {
            let mut values = smallvec::smallvec![];
            for f in fields {
                let cv = match self.field_index.get(f) {
                    Some(&idx) => cvs.get(idx).cloned().unwrap_or(CompactValue::Null),
                    None => CompactValue::Null,
                };
                values.push(cv);
            }
            let mut row = Row {
                key: *key,
                field_names: Arc::clone(field_names_arc),
                values,
            };
            Self::normalize_decimal_row(&dec_cols, &mut row);
            rows.push(row);
        }
        rows
    }

    /// 过滤扫描 — 调度子函数完成 Aeris 筛选、块扫描（SIMD/标量）和缓冲区扫描
    pub fn scan_filtered(&self, filters: &HashMap<String, Value>) -> Vec<Row> {
        self.scan_filtered_impl(filters, None)
    }

    /// 过滤+投影组合扫描 — WHERE 过滤后只组装投影列（跳过不关心的列）
    ///
    /// 例如 `SELECT a, b FROM t WHERE c = 5`：
    /// 过滤条件列 c 直接从 block.columns 读取（与组装解耦），
    /// 命中行只组装 a、b 两列，不读其余列，减少内存分配和 CPU 开销。
    pub fn scan_filtered_projected(
        &self,
        filters: &HashMap<String, Value>,
        fields: &[String],
    ) -> Vec<Row> {
        if fields.is_empty() {
            return self.scan_filtered(filters);
        }
        // 构建投影规格：field_name → column index（与 scan_projected 一致的映射）
        let col_indices: Vec<usize> = fields
            .iter()
            .filter_map(|f| self.field_index.get(f).copied())
            .collect();
        let proj = super::pax_scan_filter::ProjectionSpec {
            col_indices,
            field_names_arc: Arc::new(fields.to_vec()),
        };
        self.scan_filtered_impl(filters, Some(&proj))
    }

    fn scan_filtered_impl(
        &self,
        filters: &HashMap<String, Value>,
        proj: Option<&super::pax_scan_filter::ProjectionSpec>,
    ) -> Vec<Row> {
        let candidates = self.aeris_candidate_blocks(filters);
        let filter_specs = self.precompute_filter_specs(filters);
        let field_names_arc = Arc::clone(&self.field_names_arc);
        let num_fields = self.field_names.len();

        let threshold = adaptive_threshold();
        let mut rows = if candidates.len() >= threshold {
            parallel_scan_filtered_blocks(&candidates, |i| {
                self.scan_single_block(
                    i,
                    &filter_specs,
                    filters,
                    &field_names_arc,
                    num_fields,
                    proj,
                )
            })
        } else {
            let mut r = Vec::new();
            for &bi in &candidates {
                r.extend(self.scan_single_block(
                    bi,
                    &filter_specs,
                    filters,
                    &field_names_arc,
                    num_fields,
                    proj,
                ));
            }
            r
        };

        // 缓冲区扫描（支持投影）
        rows.extend(match proj {
            Some(spec) => self.scan_buffer_filtered_projected(filters, spec),
            None => self.scan_buffer_filtered(filters),
        });
        rows
    }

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
                        .is_some_and(|zm| !super::utils::zone_overlaps_hint(zm, h))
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
    fn tail_keys_from_buffers(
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
    fn scan_columns_impl(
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
                super::utils::zone_map_record_check();
                if pruned_hints.iter().any(|(col_idx, h)| {
                    block
                        .columns
                        .get(*col_idx)
                        .and_then(|c| c.zone_map.as_ref())
                        .is_some_and(|zm| {
                            !super::utils::zone_overlaps_hint(
                                zm,
                                h,
                            )
                        })
                }) {
                    super::utils::zone_map_record_skip();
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
    fn tail_rows_from_buffers(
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

/// plan32 G2：干净块的列 buffer → Shared ChunkColumn（Arc 共享，零 gather）。
///
/// 只覆盖 Arrow 同构的 backing（I64/I32/U64/F64/Bool/Str/Decimal128/Date/Time/
/// Timestamp）；窄整数（I8/I16/U8/U16/F32/I4）与罕见 backing（Json/Uuid/IPv/
/// Point/Rect/Bytes）返回 None，由调用方逐行 gather 回退（值映射与 gather 路径
/// 逐一相同：窄整数 widen、Bytes hex——回退语义零偏差）。
/// nulls 共享块级 null_bitmap 的 Arc 化拷贝（O(n) bool 拷贝，远小于逐值 gather）。
fn shared_chunk_column(
    col_block: &crate::columnar_store::ColumnBlock,
) -> Option<pks_common::storage_backend::ChunkColumn> {
    use crate::columnar_store::types::TypedColumn as TC;
    use pks_common::storage_backend::ChunkColumn;
    use std::sync::Arc;

    // pending 非空（未 finalize / update 过的列）不能共享——调用方已保证，双保险
    if !col_block.pending.is_empty() {
        return None;
    }
    let nulls = std::sync::Arc::new(pks_common::storage_backend::NullMask::new(
        col_block.null_bitmap.clone(),
    ));
    Some(match &col_block.data {
        TC::I64(v) | TC::Time(v) | TC::Timestamp(v) => ChunkColumn::SharedI64 {
            values: Arc::clone(v),
            nulls,
        },
        TC::I32(v) => ChunkColumn::SharedI64 {
            values: Arc::new(v.iter().map(|&x| x as i64).collect()),
            nulls,
        },
        TC::Date(v) => ChunkColumn::SharedI64 {
            values: Arc::new(v.iter().map(|&x| x as i64).collect()),
            nulls,
        },
        TC::U64(_) => {
            // U64 走 gather 产出 ChunkColumn::U64（CompactValue::U64 语义：超大值
            // 在 Arrow 侧转 null）。共享为 I64 会把超大 u64 变负数 i64——语义漂移，
            // 且 U64 列仅 schemaless 路径产出（罕见），回退 gather 保精确对拍。
            return None;
        }
        TC::F64(v) => ChunkColumn::SharedF64 {
            values: Arc::clone(v),
            nulls,
        },
        TC::Bool(v) => ChunkColumn::SharedBool {
            values: Arc::clone(v),
            nulls,
        },
        TC::Str(v) => ChunkColumn::SharedVarStr {
            buf: Arc::clone(v),
            nulls,
        },
        TC::Decimal128(v, scale) => ChunkColumn::SharedDecimal128 {
            values: Arc::clone(v),
            scale: *scale,
            nulls,
        },
        // 窄整数/罕见 backing：回退 gather（映射语义与 gather_typed_column 相同）
        TC::I4(_)
        | TC::I8(_)
        | TC::I16(_)
        | TC::U8(_)
        | TC::U16(_)
        | TC::U32(_)
        | TC::F32(_)
        | TC::Bytes(_)
        | TC::Json(_)
        | TC::Uuid(_)
        | TC::IPv4(_)
        | TC::IPv6(_)
        | TC::MacAddr(_)
        | TC::Point(_)
        | TC::Rect(_)
        // batch-3：向量不进通用 chunk（ANN 专用路径消费）
        | TC::Vector(_)
        // batch-4：嵌套同裁决（专用 JSON 路径）
        | TC::List(_)
        | TC::Struct(_) => return None,
    })
}

/// 单列 typed 批量 gather：按 live 行偏移整列收集，每列一次 match 分派。
///
/// 与逐值 `column_get_compact` 的等价性（typed_get_compact 映射的批量版）：
/// - 有符号整数/时间/Decimal128 → I64；无符号整数 → U64；F32/F64 → F64；Bool → Bool
/// - Str → VarStr（原文）；Bytes → VarStr（hex 文本）
/// - Json/Uuid/IPv4/IPv6/MacAddr/Point/Rect → Compact 逐值回退（与旧行为完全一致）
/// - null_bitmap 命中 → nulls[i]=true（typed 路径）/ CompactValue::Null（回退路径）
/// - pending 非空（未 finalize）→ 整列 Compact 逐值回退（column_get_compact 同样回退）
///
/// 列装配的分发头：phys 变体 × null 位图 × pending 状态的组合分发，
/// 每个分支对应一种物理编码，拆分会打散分发表。
#[allow(clippy::cognitive_complexity)]
fn gather_typed_column(
    col_block: &crate::columnar_store::ColumnBlock,
    live: &[usize],
    field_types: &[FieldType],
    col_idx: usize,
) -> pks_common::storage_backend::ChunkColumn {
    use crate::columnar_store::types::TypedColumn as TC;
    use pks_common::storage_backend::ChunkColumn;

    let null_bitmap = &col_block.null_bitmap;
    let n = live.len();

    // 未 finalize（pending 非空）或越界防护：整列逐值回退，语义零偏差
    if !col_block.pending.is_empty() {
        let mut col = Vec::with_capacity(n);
        for &o in live {
            col.push(super::pax_blocks::column_get_compact(col_block, o));
        }
        return ChunkColumn::Compact(col);
    }

    // Decimal 列：直接读 i128 + scale，不走 typed_get_compact 的 I64 降位
    if col_idx < field_types.len() && matches!(&field_types[col_idx], FieldType::Decimal { .. }) {
        let scale = match &field_types[col_idx] {
            FieldType::Decimal { scale, .. } => *scale,
            _ => 0,
        };
        let TC::Decimal128(v, _) = &col_block.data else {
            // 罕见 backing 非 Decimal128（旧数据或 mixed）→ 逐值回退
            let mut col = Vec::with_capacity(n);
            for &o in live {
                if null_bitmap.get(o).copied().unwrap_or(true) {
                    col.push(pks_common::value::CompactValue::Null);
                } else {
                    col.push(super::pax_blocks::typed_get_compact(&col_block.data, o));
                }
            }
            return ChunkColumn::Compact(col);
        };
        let mut values = Vec::with_capacity(n);
        let mut nulls = Vec::with_capacity(n);
        for &o in live {
            let is_null = null_bitmap.get(o).copied().unwrap_or(true);
            nulls.push(is_null);
            values.push(if is_null { 0 } else { v[o] });
        }
        return ChunkColumn::Decimal128 {
            values,
            scale,
            nulls: nulls.into(),
        };
    }

    match &col_block.data {
        // ── 半字节整数（-8~7 nibble 打包）→ I64 ──
        TC::I4(i4) => gather_i4_nibble(i4, null_bitmap, live),
        TC::I8(v) => gather_signed(v, null_bitmap, live, |x| x as i64),
        TC::I16(v) => gather_signed(v, null_bitmap, live, |x| x as i64),
        TC::I32(v) => gather_signed(v, null_bitmap, live, |x| x as i64),
        TC::I64(v) => gather_signed(v, null_bitmap, live, |x| x),
        // ── 无符号整数族 → U64 ──
        TC::U8(v) => gather_unsigned(v, null_bitmap, live, |x| x as u64),
        TC::U16(v) => gather_unsigned(v, null_bitmap, live, |x| x as u64),
        TC::U32(v) => gather_unsigned(v, null_bitmap, live, |x| x as u64),
        TC::U64(v) => gather_unsigned(v, null_bitmap, live, |x| x),
        // ── 浮点 → F64 ──
        TC::F32(v) => gather_f64(v, null_bitmap, live, |x| x as f64),
        TC::F64(v) => gather_f64(v, null_bitmap, live, |x| x),
        // ── 时间（物理整数）→ I64 ──
        TC::Date(v) => gather_signed(v, null_bitmap, live, |x| x as i64),
        TC::Time(v) => gather_signed(v, null_bitmap, live, |x| x),
        TC::Timestamp(v) => gather_signed(v, null_bitmap, live, |x| x),
        // ── Bool ──
        TC::Bool(v) => {
            let mut values = Vec::with_capacity(n);
            let mut nulls = Vec::with_capacity(n);
            for &o in live {
                nulls.push(null_bitmap.get(o).copied().unwrap_or(true));
                values.push(v.get(o).copied().unwrap_or(false));
            }
            ChunkColumn::Bool {
                values,
                nulls: nulls.into(),
            }
        }
        // ── Str → VarStr（原文）──
        TC::Str(v) => gather_varstr(v.len(), null_bitmap, live, |o| {
            v.get_str(o).map(|s| s.as_bytes().to_vec())
        }),
        // ── Bytes → VarStr（hex 文本，与 typed_get_compact 的 hex 映射一致）──
        TC::Bytes(v) => gather_varstr(v.len(), null_bitmap, live, |o| {
            v.get(o)
                .map(|b| super::pax_blocks::hex_encode(b).into_bytes())
        }),
        // ── 罕见 backing：逐值回退（typed_get_compact 语义零偏差；
        //    Decimal128 的 I64 降位映射也保持原样，原生 Decimal 载体是后续工作）──
        data @ (TC::Json(_)
        | TC::Decimal128(_, _)
        | TC::Uuid(_)
        | TC::IPv4(_)
        | TC::IPv6(_)
        | TC::MacAddr(_)
        | TC::Point(_)
        | TC::Rect(_)
        // batch-3：向量 gather 走 JSON 文本占位（通用行读兼容；ANN 专用路径不经过此处）
        // batch-4：嵌套同口径（typed_get_compact Json 文本）
        | TC::Vector(_) | TC::List(_) | TC::Struct(_)) => {
            let mut col = Vec::with_capacity(n);
            for &o in live {
                if null_bitmap.get(o).copied().unwrap_or(true) {
                    col.push(CompactValue::Null);
                } else {
                    col.push(super::pax_blocks::typed_get_compact(data, o));
                }
            }
            ChunkColumn::Compact(col)
        }
    }
}

/// plan36 S2：单个磁盘块 → ColumnarChunk（lazy 扫描专用）。
///
/// 懒加载块刚解压即消：无删除（deleted 恒 false）、pending 恒空——eager
/// `scan_columns_impl` 对这种块的唯一合法产出就是「gather」，本函数以同一
/// `gather_typed_column` 走**同一转换器**（差分测试的等价性锚点，不是第二
/// 套实现）。`exclude_keys` = delta 层（WAL replay/后续写入）已覆盖的键——
/// 覆盖语义与 eager 的热区排除一致（stable 旧行剔除，delta 新行由尾块补充）。
/// fields 空 = 全列；fields 含表外列 → 全 Null 列（与 eager 投影语义一致）。
/// pub：诊断工具（examples/q1_q6_phase_timing.rs 分相计时）与外部消费方需要
/// 直接驱动"块 → chunk"转换；转换器本体仍是 `gather_typed_column` 单份实现。
pub fn lazy_block_chunk(
    block: &crate::pax_backend::pax_blocks::PaxBlock,
    entity: &pks_common::entity::EntityDef,
    fields: &[String],
    exclude_keys: &std::collections::HashSet<i64>,
) -> pks_common::storage_backend::ColumnarChunk {
    use pks_common::storage_backend::ChunkColumn;

    let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
    let n = block.row_count;
    let col_indices: Vec<usize> = if fields.is_empty() {
        (0..field_names.len()).collect()
    } else {
        fields
            .iter()
            .map(|f| field_names.iter().position(|nm| nm == f).unwrap_or(usize::MAX))
            .collect()
    };
    let field_types: Vec<pks_common::entity::FieldType> =
        entity.fields.iter().map(|f| f.field_type.clone()).collect();

    // 行级排除（delta 覆盖键；空集 = 恒等序列，与 eager live 序列同构）
    let live: Vec<usize> = (0..n)
        .filter(|&o| !exclude_keys.contains(&block.keys[o]))
        .collect();

    // plan38 S3 快路径：无 delta 排除（live = 全行恒等）时整列 Arc 共享直出
    // （省 gather 逐值拷贝；TPC-H 全表扫恒命中）。lazy 块解压即消（deleted
    // 恒 false、pending 恒空），天然满足 shared_chunk_column 的干净块前提；
    // backing 不在共享集的列回退 gather，值映射语义零偏差。
    if exclude_keys.is_empty() {
        let mut columns: Vec<ChunkColumn> = Vec::with_capacity(col_indices.len());
        let all_rows: Vec<usize> = (0..n).collect();
        for &col_idx in &col_indices {
            if col_idx == usize::MAX || col_idx >= block.columns.len() {
                columns.push(ChunkColumn::Compact(vec![
                    pks_common::value::CompactValue::Null;
                    n
                ]));
                continue;
            }
            match shared_chunk_column(&block.columns[col_idx]) {
                Some(col) => columns.push(col),
                None => columns.push(gather_typed_column(
                    &block.columns[col_idx],
                    &all_rows,
                    &field_types,
                    col_idx,
                )),
            }
        }
        return pks_common::storage_backend::ColumnarChunk {
            keys: block.keys.clone(),
            columns,
            field_names: proj_fields_lazy(fields, field_names),
        };
    }

    let mut columns: Vec<ChunkColumn> = Vec::with_capacity(col_indices.len());
    for &col_idx in &col_indices {
        if col_idx == usize::MAX || col_idx >= block.columns.len() {
            // 投影列不在本块：全 Null（语义与 eager gather 路径一致）
            columns.push(ChunkColumn::Compact(vec![
                pks_common::value::CompactValue::Null;
                live.len()
            ]));
            continue;
        }
        columns.push(gather_typed_column(
            &block.columns[col_idx],
            &live,
            &field_types,
            col_idx,
        ));
    }
    let proj_fields: Vec<String> = proj_fields_lazy(fields, field_names);
    pks_common::storage_backend::ColumnarChunk {
        keys: live.iter().map(|&o| block.keys[o]).collect(),
        columns,
        field_names: proj_fields,
    }
}

/// lazy_block_chunk 的投影字段名（两条路径共用）：fields 空 = 全列。
#[inline]
fn proj_fields_lazy(fields: &[String], field_names: Vec<String>) -> Vec<String> {
    if fields.is_empty() {
        field_names
    } else {
        fields.to_vec()
    }
}

/// 半字节整数列批量 gather（I4 nibble 打包 → I64，符号扩展与 column_get_compact 一致）
fn gather_i4_nibble(
    i4: &crate::columnar_store::types::I4Buffer,
    null_bitmap: &[bool],
    live: &[usize],
) -> pks_common::storage_backend::ChunkColumn {
    use pks_common::storage_backend::ChunkColumn;
    let buf = i4.buf();
    let mut values = Vec::with_capacity(live.len());
    let mut nulls = Vec::with_capacity(live.len());
    for &o in live {
        nulls.push(null_bitmap.get(o).copied().unwrap_or(true));
        let v = if o < i4.len() {
            let packed = buf.get(o / 2).copied().unwrap_or(0);
            let nibble = if o.is_multiple_of(2) {
                (packed >> 4) & 0x0F
            } else {
                packed & 0x0F
            };
            if nibble >= 8 {
                ((nibble as i8) - 16) as i64
            } else {
                nibble as i64
            }
        } else {
            0
        };
        values.push(v);
    }
    ChunkColumn::I64 {
        values,
        nulls: nulls.into(),
    }
}

/// 变长字符串列批量 gather（Str 原文 / Bytes hex 文本 → 单缓冲 VarStr）。
/// fetch 返回该行的字节切片（None 或 null 行 → 空串 + null 标记）。
fn gather_varstr(
    len_hint: usize,
    null_bitmap: &[bool],
    live: &[usize],
    fetch: impl Fn(usize) -> Option<Vec<u8>>,
) -> pks_common::storage_backend::ChunkColumn {
    use pks_common::storage_backend::ChunkColumn;
    let mut bytes = Vec::with_capacity(live.len().min(len_hint) * 16);
    let mut offsets = Vec::with_capacity(live.len() + 1);
    let mut nulls = Vec::with_capacity(live.len());
    offsets.push(0u32);
    for &o in live {
        let is_null = null_bitmap.get(o).copied().unwrap_or(true);
        nulls.push(is_null);
        if !is_null && let Some(b) = fetch(o) {
            bytes.extend_from_slice(&b);
        }
        offsets.push(bytes.len() as u32);
    }
    ChunkColumn::VarStr {
        bytes,
        offsets,
        nulls: nulls.into(),
    }
}

/// 有符号整数列批量 gather（I8~I64/Date/Time/Timestamp → I64）
fn gather_signed<T: Copy>(
    v: &[T],
    null_bitmap: &[bool],
    live: &[usize],
    cast: impl Fn(T) -> i64,
) -> pks_common::storage_backend::ChunkColumn {
    let mut values = Vec::with_capacity(live.len());
    let mut nulls = Vec::with_capacity(live.len());
    for &o in live {
        nulls.push(null_bitmap.get(o).copied().unwrap_or(true));
        values.push(v.get(o).map(|&x| cast(x)).unwrap_or(0));
    }
    pks_common::storage_backend::ChunkColumn::I64 {
        values,
        nulls: nulls.into(),
    }
}

/// 无符号整数列批量 gather（U8~U64 → U64）
fn gather_unsigned<T: Copy>(
    v: &[T],
    null_bitmap: &[bool],
    live: &[usize],
    cast: impl Fn(T) -> u64,
) -> pks_common::storage_backend::ChunkColumn {
    let mut values = Vec::with_capacity(live.len());
    let mut nulls = Vec::with_capacity(live.len());
    for &o in live {
        nulls.push(null_bitmap.get(o).copied().unwrap_or(true));
        values.push(v.get(o).map(|&x| cast(x)).unwrap_or(0));
    }
    pks_common::storage_backend::ChunkColumn::U64 {
        values,
        nulls: nulls.into(),
    }
}

/// 浮点列批量 gather（F32/F64 → F64）
fn gather_f64<T: Copy>(
    v: &[T],
    null_bitmap: &[bool],
    live: &[usize],
    cast: impl Fn(T) -> f64,
) -> pks_common::storage_backend::ChunkColumn {
    let mut values = Vec::with_capacity(live.len());
    let mut nulls = Vec::with_capacity(live.len());
    for &o in live {
        nulls.push(null_bitmap.get(o).copied().unwrap_or(true));
        values.push(v.get(o).map(|&x| cast(x)).unwrap_or(0.0));
    }
    pks_common::storage_backend::ChunkColumn::F64 {
        values,
        nulls: nulls.into(),
    }
}

#[cfg(test)]
mod pax_scan_route_tests {
    use crate::pax_backend::PaxTable;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::value::CompactValue;
    use serde_json::json;

    fn table_3rows() -> PaxTable {
        let entity = EntityDef {
            table_name: "scan_t".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        };
        let mut t = PaxTable::new(&entity);
        t.insert_compact_batch(vec![
            (1, vec![CompactValue::I64(1), CompactValue::String("a".into())]),
            (2, vec![CompactValue::I64(2), CompactValue::String("b".into())]),
            (3, vec![CompactValue::I64(3), CompactValue::String("c".into())]),
        ]);
        t
    }

    #[test]
    fn scan_all_returns_buffer_rows() {
        let t = table_3rows();
        let rows = t.scan_all();
        assert_eq!(rows.len(), 3);
        let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
        assert_eq!(keys, vec![1, 2, 3]);
    }

    #[test]
    fn scan_projected_subset_columns() {
        let t = table_3rows();
        let rows = t.scan_projected(&["name".to_string()]);
        assert_eq!(rows.len(), 3);
        // 只含 name 列
        assert!(rows.iter().all(|r| r.field_names.as_ref().len() == 1));
        assert!(rows.iter().all(|r| r.field_names[0] == "name"));
    }

    #[test]
    fn scan_filtered_by_field() {
        let t = table_3rows();
        let filters: std::collections::HashMap<String, serde_json::Value> =
            std::collections::HashMap::from([("id".to_string(), json!(2))]);
        let rows = t.scan_filtered(&filters);
        assert_eq!(rows.len(), 1, "单行命中");
        assert_eq!(rows[0].key, 2);
    }

    #[test]
    fn scan_filtered_no_match_empty() {
        let t = table_3rows();
        let filters: std::collections::HashMap<String, serde_json::Value> =
            std::collections::HashMap::from([("id".to_string(), json!(999))]);
        assert!(t.scan_filtered(&filters).is_empty());
    }

    #[test]
    fn scan_filtered_projected_combo() {
        let t = table_3rows();
        let filters: std::collections::HashMap<String, serde_json::Value> =
            std::collections::HashMap::from([("name".to_string(), json!("a"))]);
        let rows = t.scan_filtered_projected(&filters, &["id".to_string()]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key, 1);
    }
}

#[cfg(test)]
mod scan_columns_deep_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::value::CompactValue;

    fn table() -> crate::pax_backend::PaxTable {
        let entity = EntityDef {
            table_name: "sc".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        };
        let mut t = crate::pax_backend::PaxTable::new(&entity);
        t.insert_compact_batch(vec![
            (1, vec![CompactValue::I64(1), CompactValue::I64(10)]),
            (2, vec![CompactValue::I64(2), CompactValue::I64(20)]),
            (3, vec![CompactValue::I64(3), CompactValue::I64(30)]),
        ]);
        t.flush_buffer();
        t
    }

    #[test]
    fn scan_columns_subset_projection() {
        let t = table();
        let chunks = t.scan_columns(&["v".to_string()], &Default::default());
        let total: usize = chunks.iter().map(|c| c.keys.len()).sum();
        assert_eq!(total, 3, "行数全量");
        assert!(chunks.iter().all(|c| c.field_names == vec!["v".to_string()]), "单列投影");
    }

    #[test]
    fn scan_columns_excludes_keys() {
        let t = table();
        let excl = std::collections::HashSet::from([1i64]);
        let chunks = t.scan_columns(&["id".to_string()], &excl);
        let keys: Vec<i64> = chunks.iter().flat_map(|c| c.keys.iter().copied()).collect();
        assert!(!keys.contains(&1) && keys.contains(&2), "排除键生效: {keys:?}");
    }

    #[test]
    fn scan_keys_pruned_keys_only_shape() {
        // plan32 W2.5：仅键扫描——columns/field_names 恒空
        let t = table();
        let chunks = t.scan_keys_pruned(&Default::default(), &Default::default());
        let total: usize = chunks.iter().map(|c| c.keys.len()).sum();
        assert_eq!(total, 3);
        assert!(
            chunks.iter().all(|c| c.columns.is_empty() && c.field_names.is_empty()),
            "零列 chunk"
        );
    }

    #[test]
    fn scan_columns_pruned_hint_unknown_column_passthrough() {
        // 未知 hint 列 = 保守放行（多扫不算错）
        let t = table();
        let mut hints = std::collections::HashMap::new();
        hints.insert(
            "ghost".to_string(),
            pks_common::storage_backend::RangeHint {
                low: Some(pks_common::storage_backend::RangeBound::Inclusive(pks_common::storage_backend::NumericOrStr::I64(100))),
                high: Some(pks_common::storage_backend::RangeBound::Inclusive(pks_common::storage_backend::NumericOrStr::I64(200))),
            },
        );
        let chunks = t.scan_columns_pruned(&["id".to_string()], &Default::default(), &hints);
        let total: usize = chunks.iter().map(|c| c.keys.len()).sum();
        assert_eq!(total, 3, "未知列 hint 恒放行");
    }
}

// ========================================================================
// 第十二批洼地清偿：lazy_block_chunk 直打矩阵。
//
// 手拼多样化 backing 的块（I4 nibble / Str 带 null / Uuid 回退）直调
// lazy_block_chunk：nibble 半字节解包、缺投影列全 Null、delta 排除路径、
// shared 不支持 backing 的 gather 回退——eager 写路径到不了的 backing 形态。
// ========================================================================
#[cfg(test)]
mod r23_lazy_block_gather_tests {
    use super::*;
    use crate::columnar_store::types::TypedColumn;
    use crate::columnar_store::{ColumnBlock, ColumnValue, Encoding};
    use crate::pax_backend::pax_blocks::PaxBlock;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use std::sync::Arc;

    fn entity2() -> EntityDef {
        EntityDef {
            table_name: "t".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn block_with_cols(cols: Vec<ColumnBlock>, n: usize) -> PaxBlock {
        PaxBlock {
            keys: (1..=n as i64).collect(),
            columns: cols,
            deleted: vec![false; n],
            row_count: n,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        }
    }

    /// I4 nibble 列：半字节解包 + 负数符号扩展（-8~7 全域）。
    #[test]
    fn r23_i4_nibble_gather() {
        let vals: Vec<ColumnValue> = vec![
            ColumnValue::I4(-8),
            ColumnValue::I4(7),
            ColumnValue::I4(-1),
            ColumnValue::I4(0),
        ];
        let col = ColumnBlock::from_values(vals);
        let block = block_with_cols(vec![col], 4);
        let chunk = lazy_block_chunk(&block, &entity2(), &[], &std::collections::HashSet::new());
        assert_eq!(chunk.keys, vec![1, 2, 3, 4]);
        match &chunk.columns[0] {
            pks_common::storage_backend::ChunkColumn::I64 { values, .. } => {
                assert_eq!(values.as_slice(), &[-8, 7, -1, 0], "nibble 符号扩展");
            }
            other => panic!("I4 应落 I64 列（收到其他 ChunkColumn 形态）"),
        }
    }

    /// 缺投影列 → 全 Null 列；delta 排除非空 → 走 live 路径（键剔除）。
    #[test]
    fn r23_missing_proj_col_and_exclude_keys() {
        let col = ColumnBlock::from_values(vec![
            ColumnValue::I64(10),
            ColumnValue::I64(20),
            ColumnValue::I64(30),
        ]);
        let block = block_with_cols(vec![col], 3);

        // 投影列 name 不在本块（col_idx=MAX）→ 全 Null（941-947）
        let chunk = lazy_block_chunk(
            &block,
            &entity2(),
            &["name".to_string()],
            &std::collections::HashSet::new(),
        );
        match &chunk.columns[0] {
            pks_common::storage_backend::ChunkColumn::Compact(vals) => {
                assert!(vals.iter().all(|v| matches!(v, CompactValue::Null)));
            }
            other => panic!("缺列应全 Null Compact（收到其他 ChunkColumn 形态）"),
        }

        // exclude_keys 非空 → 第二条路径（939-961）：key 2 被 delta 覆盖剔除
        let mut exclude = std::collections::HashSet::new();
        exclude.insert(2i64);
        let chunk = lazy_block_chunk(&block, &entity2(), &[], &exclude);
        assert_eq!(chunk.keys, vec![1, 3], "被覆盖键应剔除");
    }

    /// Str 列带 Null 走 gather（exclude 非空绕开 shared 快路径）：
    /// gather_varstr 的 null 行不贡献字节、offsets 推进（1022-1029）。
    #[test]
    fn r23_varstr_null_rows_gather() {
        let col = ColumnBlock::from_values(vec![
            ColumnValue::Str("alpha".into()),
            ColumnValue::Null,
            ColumnValue::Str("β".into()),
        ]);
        let block = block_with_cols(vec![col], 3);
        // exclude 一个不存在的键 → 走 gather 路径（live = 全行恒等）
        let mut exclude = std::collections::HashSet::new();
        exclude.insert(999i64);
        let chunk = lazy_block_chunk(&block, &entity2(), &[], &exclude);
        match &chunk.columns[0] {
            pks_common::storage_backend::ChunkColumn::VarStr { bytes, offsets, .. } => {
                // "alpha"(5B) + "β"(2B) = 7B；null 行不贡献字节
                assert_eq!(bytes.len(), 7);
                assert_eq!(offsets.len(), 4, "3 行 + 1 哨兵 offsets");
            }
            other => panic!("Str 应落 VarStr（收到其他 ChunkColumn 形态）"),
        }
    }

    /// shared 不支持的 backing（Uuid）→ gather 回退 Compact 逐值臂（858-864）。
    #[test]
    fn r23_uuid_fallback_gather() {
        let col = ColumnBlock::from_values(vec![
            ColumnValue::Uuid(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10),
            ColumnValue::Null,
        ]);
        let block = block_with_cols(vec![col], 2);
        let chunk = lazy_block_chunk(&block, &entity2(), &[], &std::collections::HashSet::new());
        match &chunk.columns[0] {
            pks_common::storage_backend::ChunkColumn::Compact(vals) => {
                assert!(matches!(vals[0], CompactValue::U64(_)) || !matches!(vals[0], CompactValue::Null));
                assert!(matches!(vals[1], CompactValue::Null));
            }
            other => panic!("Uuid 应回退 Compact（收到其他 ChunkColumn 形态）"),
        }
    }

    /// TypedColumn::I64 直装块经 shared 快路径（shared_chunk_column Some 臂）。
    #[test]
    fn r23_shared_arc_fast_path() {
        let col = ColumnBlock {
            data: TypedColumn::I64(Arc::new(vec![1, 2, 3])),
            pending: Vec::new(),
            null_bitmap: vec![false; 3],
            zone_map: None,
            encoding: Encoding::Plain,
            row_count: 3,
        };
        let block = block_with_cols(vec![col], 3);
        let chunk = lazy_block_chunk(&block, &entity2(), &["id".to_string()], &std::collections::HashSet::new());
        assert_eq!(chunk.columns.len(), 1);
        assert_eq!(chunk.keys, vec![1, 2, 3]);
    }
}
