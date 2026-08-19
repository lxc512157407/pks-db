//! PaxTable 扫描方法
//!
//! 全扫描、投影扫描、过滤扫描（scan_filtered 的子函数见 pax_scan_filter.rs）

use crate::storage::pax_parallel::{
    adaptive_threshold, parallel_scan_blocks, parallel_scan_filtered_blocks,
};
use crate::storage::pks_backend::{CompactValue, Row};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

impl super::PaxTable {
    /// 全扫描 — 自适应并行
    pub fn scan_all(&self) -> Vec<Row> {
        let threshold = adaptive_threshold();

        let mut rows = if self.blocks.len() >= threshold {
            parallel_scan_blocks(self.blocks.len(), |i| {
                self.blocks[i].scan_rows(&self.field_names)
            })
        } else {
            let mut r = Vec::with_capacity(self.total_rows);
            for block in &self.blocks {
                r.extend(block.scan_rows(&self.field_names));
            }
            r
        };

        // 扫描缓冲区（Vec<Value> 按 schema 序，零 hash）
        for (key, values) in &self.buffer {
            rows.push(super::utils::vec_values_to_row(
                *key,
                values,
                &self.field_names,
            ));
        }

        // 扫描 buffer_compact（CompactValue 二进制路径，DSQP 协议写入未旋转的行）
        let field_names_arc = &self.field_names_arc;
        for (key, cvs) in &self.buffer_compact {
            rows.push(super::utils::compact_slice_to_row(
                *key,
                cvs,
                field_names_arc,
            ));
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

        // B76: 使用与 scan_all 一致的自适应并行扫描
        let threshold = adaptive_threshold();
        let mut rows = if self.blocks.len() >= threshold {
            parallel_scan_blocks(self.blocks.len(), |i| {
                self.blocks[i].scan_rows_projected(&col_indices, fields)
            })
        } else {
            let mut r = Vec::with_capacity(self.total_rows);
            for block in &self.blocks {
                r.extend(block.scan_rows_projected(&col_indices, fields));
            }
            r
        };

        // 缓冲区投影（Vec<Value> 按 schema 序，用 field_index 零 hash）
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
            rows.push(Row {
                key: *key,
                field_names: Arc::clone(&field_names_arc),
                values,
            });
        }

        // buffer_compact 投影（CompactValue 二进制路径）
        for (key, cvs) in &self.buffer_compact {
            let mut values = smallvec::smallvec![];
            for f in fields {
                let cv = match self.field_index.get(f) {
                    Some(&idx) => cvs.get(idx).cloned().unwrap_or(CompactValue::Null),
                    None => CompactValue::Null,
                };
                values.push(cv);
            }
            rows.push(Row {
                key: *key,
                field_names: Arc::clone(&field_names_arc),
                values,
            });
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
    ) -> Vec<crate::storage::pks_backend::ColumnarChunk> {
        use crate::storage::pks_backend::ChunkColumn;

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

        let mut chunks: Vec<crate::storage::pks_backend::ColumnarChunk> = Vec::new();

        // 1. 已旋转列块：按列 typed 批量 gather（主收益路径——不经行组装）
        for block in &self.blocks {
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
                    columns.push(gather_typed_column(&block.columns[col_idx], &live));
                } else {
                    // 投影列不在本块：全 Null（语义与旧逐值路径一致）
                    columns.push(ChunkColumn::Compact(vec![CompactValue::Null; n]));
                }
            }
            chunks.push(crate::storage::pks_backend::ColumnarChunk {
                keys,
                columns,
                field_names: proj_fields.clone(),
            });
        }

        // 2. 行格式缓冲区（少量未旋转行）：组装成投影行后转列，追加为尾块
        let mut tail_rows: Vec<Row> = Vec::new();
        let field_names_arc = &self.field_names_arc;
        for (key, vals) in &self.buffer {
            if exclude_keys.contains(key) {
                continue;
            }
            let mut values = smallvec::smallvec![];
            for f in &proj_fields {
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
                field_names: Arc::clone(field_names_arc),
                values,
            });
        }
        for (key, cvs) in &self.buffer_compact {
            if exclude_keys.contains(key) {
                continue;
            }
            let mut values = smallvec::smallvec![];
            for f in &proj_fields {
                let cv = match self.field_index.get(f) {
                    Some(&idx) => cvs.get(idx).cloned().unwrap_or(CompactValue::Null),
                    None => CompactValue::Null,
                };
                values.push(cv);
            }
            tail_rows.push(Row {
                key: *key,
                field_names: Arc::clone(field_names_arc),
                values,
            });
        }
        if !tail_rows.is_empty() {
            chunks.push(crate::storage::pks_backend::ColumnarChunk::from_rows(
                tail_rows,
                &proj_fields,
            ));
        }

        chunks
    }
}

/// 单列 typed 批量 gather：按 live 行偏移整列收集，每列一次 match 分派。
///
/// 与逐值 `column_get_compact` 的等价性（typed_get_compact 映射的批量版）：
/// - 有符号整数/时间/Decimal128 → I64；无符号整数 → U64；F32/F64 → F64；Bool → Bool
/// - Str → VarStr（原文）；Bytes → VarStr（hex 文本）
/// - Json/Uuid/IPv4/IPv6/MacAddr/Point/Rect → Compact 逐值回退（与旧行为完全一致）
/// - null_bitmap 命中 → nulls[i]=true（typed 路径）/ CompactValue::Null（回退路径）
/// - pending 非空（未 finalize）→ 整列 Compact 逐值回退（column_get_compact 同样回退）
fn gather_typed_column(
    col_block: &crate::storage::columnar_store::ColumnBlock,
    live: &[usize],
) -> crate::storage::pks_backend::ChunkColumn {
    use crate::storage::columnar_store::types::TypedColumn as TC;
    use crate::storage::pks_backend::ChunkColumn;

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

    match &col_block.data {
        // ── 有符号整数族 → I64 ──
        TC::I4(i4) => {
            let buf = i4.buf();
            let mut values = Vec::with_capacity(n);
            let mut nulls = Vec::with_capacity(n);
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
            ChunkColumn::I64 { values, nulls }
        }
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
            ChunkColumn::Bool { values, nulls }
        }
        // ── Str → VarStr（原文）──
        TC::Str(v) => {
            let mut bytes = Vec::with_capacity(n * 16);
            let mut offsets = Vec::with_capacity(n + 1);
            let mut nulls = Vec::with_capacity(n);
            offsets.push(0u32);
            for &o in live {
                let is_null = null_bitmap.get(o).copied().unwrap_or(true);
                nulls.push(is_null);
                if !is_null {
                    if let Some(s) = v.get_str(o) {
                        bytes.extend_from_slice(s.as_bytes());
                    }
                }
                offsets.push(bytes.len() as u32);
            }
            ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls,
            }
        }
        // ── Bytes → VarStr（hex 文本，与 typed_get_compact 的 hex 映射一致）──
        TC::Bytes(v) => {
            let mut bytes = Vec::with_capacity(n * 16);
            let mut offsets = Vec::with_capacity(n + 1);
            let mut nulls = Vec::with_capacity(n);
            offsets.push(0u32);
            for &o in live {
                let is_null = null_bitmap.get(o).copied().unwrap_or(true);
                nulls.push(is_null);
                if !is_null {
                    if let Some(b) = v.get(o) {
                        let hex = super::pax_blocks::hex_encode(b);
                        bytes.extend_from_slice(hex.as_bytes());
                    }
                }
                offsets.push(bytes.len() as u32);
            }
            ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls,
            }
        }
        // ── 罕见 backing：逐值回退（typed_get_compact 语义零偏差；
        //    Decimal128 的 I64 降位映射也保持原样，原生 Decimal 载体是后续工作）──
        data @ (TC::Json(_)
        | TC::Decimal128(_)
        | TC::Uuid(_)
        | TC::IPv4(_)
        | TC::IPv6(_)
        | TC::MacAddr(_)
        | TC::Point(_)
        | TC::Rect(_)) => {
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

/// 有符号整数列批量 gather（I8~I64/Date/Time/Timestamp → I64）
fn gather_signed<T: Copy>(
    v: &[T],
    null_bitmap: &[bool],
    live: &[usize],
    cast: impl Fn(T) -> i64,
) -> crate::storage::pks_backend::ChunkColumn {
    let mut values = Vec::with_capacity(live.len());
    let mut nulls = Vec::with_capacity(live.len());
    for &o in live {
        nulls.push(null_bitmap.get(o).copied().unwrap_or(true));
        values.push(v.get(o).map(|&x| cast(x)).unwrap_or(0));
    }
    crate::storage::pks_backend::ChunkColumn::I64 { values, nulls }
}

/// 无符号整数列批量 gather（U8~U64 → U64）
fn gather_unsigned<T: Copy>(
    v: &[T],
    null_bitmap: &[bool],
    live: &[usize],
    cast: impl Fn(T) -> u64,
) -> crate::storage::pks_backend::ChunkColumn {
    let mut values = Vec::with_capacity(live.len());
    let mut nulls = Vec::with_capacity(live.len());
    for &o in live {
        nulls.push(null_bitmap.get(o).copied().unwrap_or(true));
        values.push(v.get(o).map(|&x| cast(x)).unwrap_or(0));
    }
    crate::storage::pks_backend::ChunkColumn::U64 { values, nulls }
}

/// 浮点列批量 gather（F32/F64 → F64）
fn gather_f64<T: Copy>(
    v: &[T],
    null_bitmap: &[bool],
    live: &[usize],
    cast: impl Fn(T) -> f64,
) -> crate::storage::pks_backend::ChunkColumn {
    let mut values = Vec::with_capacity(live.len());
    let mut nulls = Vec::with_capacity(live.len());
    for &o in live {
        nulls.push(null_bitmap.get(o).copied().unwrap_or(true));
        values.push(v.get(o).map(|&x| cast(x)).unwrap_or(0.0));
    }
    crate::storage::pks_backend::ChunkColumn::F64 { values, nulls }
}
