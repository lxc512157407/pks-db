//! bitcask 热区/投机列/懒扫描（原 backend_impl.rs 尾部 impl PaxBackend，1:1）。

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

impl PaxBackend {
    /// bitcask 热区当前行数（O(1)：engine 侧 AtomicU64）。表不存在返回 0。
    pub(crate) fn bitcask_hot_rows(&self, table: &str) -> PksResult<u64> {
        pks_common::storage_backend::StorageBackend::count(&self.bitcask, table).or(Ok(0))
    }

    /// 投机列拼装喂入：insert_binary / replace_binary 写入成功后调用。
    ///
    /// schema 从 PaxTable 权威取（field_names_arc 复用 Arc，零 clone）；
    /// 表不存在 / 纯内存 WAL replay 等场景静默跳过（投机器可选，正确性零依赖）。
    /// 失败永不阻断主路径——喂入是旁路加速，出错即当未发生。
    pub(crate) fn feed_speculative_columns(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> PksResult<()> {
        let Some(table_arc) = self.tables.get(table) else {
            return Ok(());
        };
        let t = table_arc.lock();
        self.speculative_columns.feed_insert(
            table,
            key,
            values.to_vec(),
            &t.field_names_arc,
            &t.field_types,
        );
        Ok(())
    }

    /// plan37：lazy 扫描的无锁并行流（provider 直取 `LazyChunkStream`，
    /// 消费方多分区并发 `next_chunk`，解码不再被 Mutex 串行化）。
    ///
    /// 非 lazy 表 / lazy 源竞态消失 → `None`（调用方回退 eager 路径）。
    pub fn lazy_chunk_stream(
        &self,
        table: &str,
        fields: &[String],
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
        gin_probes: &[pks_common::storage_backend::GinProbe],
    ) -> PksResult<
        Option<(
            std::sync::Arc<crate::pax_backend::pax_lazy_stream::LazyChunkStream>,
            usize,
        )>,
    > {
        self.build_lazy_stream(table, fields, hints, false, gin_probes)
    }

    /// 零投影（COUNT(*) 等）专用：fields 为空时全列跳帧不解压，keys 钉行数。
    pub fn lazy_chunk_stream_keys_only(
        &self,
        table: &str,
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
    ) -> PksResult<
        Option<(
            std::sync::Arc<crate::pax_backend::pax_lazy_stream::LazyChunkStream>,
            usize,
        )>,
    > {
        self.build_lazy_stream(table, &[], hints, true, &[])
    }

    /// P3（lazy DML）：lazy 表全表行枚举（chunk 流 → Row），覆盖磁盘 stable +
    /// delta 尾块 + bitcask 热区（与 lazy 读路径同一合并语义）。
    ///
    /// 供 provider 的 DELETE/UPDATE 行集枚举用——此前 fail-closed 拒绝因为
    /// scan/do_scan 只见 delta 表（磁盘驻留行静默漏删/漏改）。返回 None =
    /// 非 lazy 表（调用方走原 eager 路径）。
    pub fn lazy_scan_all_rows(
        &self,
        table: &str,
    ) -> PksResult<Option<Vec<pks_common::value::Row>>> {
        let entity = match self.entity_graph.read().get(table) {
            Some(e) => e.clone(),
            None => return Err(PksError::TableNotFound(table.to_string())),
        };
        let names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
        let Some((stream, _)) =
            self.build_lazy_stream(table, &names, &std::collections::HashMap::new(), false, &[])?
        else {
            return Ok(None);
        };
        let field_names: std::sync::Arc<Vec<String>> = std::sync::Arc::new(names);
        let mut rows: Vec<pks_common::value::Row> = Vec::new();
        while let Some(chunk) = stream.next_chunk() {
            let chunk = chunk?;
            let n = chunk.num_rows();
            for i in 0..n {
                let values: smallvec::SmallVec<[pks_common::value::CompactValue; 8]> =
                    chunk.columns.iter().map(|col| col.get_compact(i)).collect();
                rows.push(pks_common::value::Row {
                    key: *chunk
                        .keys
                        .get(i)
                        .ok_or_else(|| PksError::Internal("lazy chunk keys underflow".into()))?,
                    field_names: std::sync::Arc::clone(&field_names),
                    values,

                 system_values: std::collections::HashMap::new(),

                 });
            }
        }
        // bitcask 热区行（开库后写入未旋转）：同 key 覆盖 stable/delta 行
        let hot = self.scan_bitcask(table)?;
        if !hot.is_empty() {
            Self::merge_rows_by_key(&mut rows, hot);
        }
        Ok(Some(rows))
    }

    /// 构建 lazy 扫描流（`scan_columns_iter` / `lazy_chunk_stream` 的共用实现）。
    ///
    /// `keys_only` 仅在 fields 空时有意义：Some([]) 投影 → 全列 O(1) 跳帧
    /// （正常投影路径传 false，语义与旧版完全一致）。
    pub(crate) fn build_lazy_stream(
        &self,
        table: &str,
        fields: &[String],
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
        keys_only: bool,
        gin_probes: &[pks_common::storage_backend::GinProbe],
    ) -> PksResult<
        Option<(
            std::sync::Arc<crate::pax_backend::pax_lazy_stream::LazyChunkStream>,
            usize,
        )>,
    > {
        let Some(src_ref) = self.lazy_sources.get(table) else {
            return Ok(None);
        };
        let src = Arc::clone(src_ref.value());
        drop(src_ref); // 释放 DashMap 分片锁——锁不跨 chunk 产出

        // delta 层键集（WAL replay / 开库后写入覆盖的 stable 键）
        let delta_keys: std::collections::HashSet<i64> = self
            .tables
            .get(table)
            .map(|t| {
                let t = t.lock();
                t.key_index
                    .collect_keys(|_| true)
                    .into_iter()
                    .chain(t.buffer.iter().map(|(k, _)| *k))
                    .chain(t.buffer_compact.iter().map(|(k, _)| *k))
                    .collect()
            })
            .unwrap_or_default();

        // v1 剪枝：主键范围 hint（idx 带每块 key 区间）。列级 zone map 在块内，
        // 剪枝权威仍在 FilterExec——多扫不算错，漏扫才是错。
        use pks_common::storage_backend::{NumericOrStr, RangeBound};
        let key_range = hints
            .get(
                &src.entity()
                    .primary_key()
                    .map(|f| f.name.clone())
                    .unwrap_or_default(),
            )
            .and_then(|h| {
                let num = |b: &RangeBound| match b {
                    RangeBound::Inclusive(NumericOrStr::I64(v))
                    | RangeBound::Exclusive(NumericOrStr::I64(v)) => Some(*v),
                    RangeBound::Inclusive(NumericOrStr::F64(v))
                    | RangeBound::Exclusive(NumericOrStr::F64(v)) => Some(*v as i64),
                    RangeBound::Inclusive(NumericOrStr::U64(v))
                    | RangeBound::Exclusive(NumericOrStr::U64(v)) => Some(*v as i64),
                    _ => None,
                };
                let lo = match &h.low {
                    Some(RangeBound::Inclusive(v)) => num(&RangeBound::Inclusive(v.clone())),
                    Some(RangeBound::Exclusive(v)) => num(&RangeBound::Exclusive(v.clone())),
                    None => None,
                };
                let hi = match &h.high {
                    Some(RangeBound::Inclusive(v)) => num(&RangeBound::Inclusive(v.clone())),
                    Some(RangeBound::Exclusive(v)) => num(&RangeBound::Exclusive(v.clone())),
                    None => None,
                };
                Some((lo?, hi?))
            });

        let entity = src.entity().clone();
        let fields_owned: Vec<String> = fields.to_vec();
        let table_owned = table.to_string();
        // delta 尾块：delta 表行（WAL replay / 开库后写入）经 eager `scan_columns`
        // 产出（buffer→行→列的既有路径，块为空 = 纯尾行；量级 = delta 行数，
        // 与 stable 规模无关）。stable 侧排除这些键（覆盖语义，见下）。
        let delta_tail: Vec<pks_common::storage_backend::ColumnarChunk> = self
            .tables
            .get(table)
            .map(|t| {
                let t = t.lock();
                if t.buffer.is_empty() && t.buffer_compact.is_empty() && t.blocks.is_empty() {
                    Vec::new()
                } else {
                    t.scan_columns(fields, &std::collections::HashSet::new())
                }
            })
            .unwrap_or_default();
        // plan37：无锁并行流——块解码在消费方各自线程内（next_chunk），
        // 不再经 Mutex 串行化。语义与旧 filter/map/chain 闭包链一致
        // （剪枝/整块 delta 排除在 next_chunk 内，行级排除在 lazy_block_chunk）。
        // BATCH-15 七期：列级 zone 剪枝 hints 换算（列名 → 盘上字段索引）。
        // 主键列的 hint 已折进 key_range（块元数据层剪枝），不重复；表外列滤除。
        let col_hints: Vec<(usize, pks_common::storage_backend::RangeHint)> = hints
            .iter()
            .filter_map(|(name, h)| {
                let idx = entity.fields.iter().position(|f| &f.name == name)?;
                Some((idx, h.clone()))
            })
            .collect();
        let stream = crate::pax_backend::pax_lazy_stream::LazyChunkStream::new(
            src,
            key_range,
            entity,
            fields_owned,
            delta_keys,
            delta_tail,
            table_owned,
            keys_only,
            col_hints,
            gin_probes.to_vec(),
        );
        let partitions = stream.partitions();
        Ok(Some((std::sync::Arc::new(stream), partitions)))
    }
}
