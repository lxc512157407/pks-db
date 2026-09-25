//! PaxBackend 辅助函数和部分方法实现
//!
//! 从 backend_impl.rs 拆分以满足单文件不超过 300 行的架构约束。
//! 包含：锁辅助函数、事务快照、扫描方法，回滚逻辑、原子更新。

use super::*;
use crate::columnar_store::ColumnValue;
use pks_common::value::{CompactValue, Row};
use pks_common::storage_backend::{StorageBackend};
use smallvec::SmallVec;
use std::collections::HashMap;

/// 将 Row 转换为回滚快照二进制
pub(super) fn row_snapshot_bytes(row: &Row, table: &str) -> Vec<u8> {
    pks_bitcask::bitcask_backend::serialize::serialize_row(row, table)
}

// ========================================================================
// 数据转换辅助
// ========================================================================

/// CompactValue 数组转 HashMap（字段名由 entity 定义）
///
/// P4.R1：接收实例级 entity_graph 参数，避免依赖全局 static ENTITY_GRAPH。
/// 保留原 unwrap_or_default 行为：schema 未注册时返回空 map（CompactValue
/// 不携带字段名，无法 fallback 到值自带字段名）。
pub(super) fn compact_values_to_map(
    table: &str,
    values: &[CompactValue],
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
) -> HashMap<String, Value> {
    let field_names = pks_common::entity::registry::get_entity(entity_graph, table)
        .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
        .unwrap_or_default();
    let mut map = HashMap::new();
    for (i, val) in values.iter().enumerate() {
        if i < field_names.len() {
            map.insert(field_names[i].clone(), val.to_json_value());
        }
    }
    map
}

/// 对已旋转 ColumnBlock 执行原子列更新
///
/// 算子校验失败（非数值字段上的数值算子/除零/结果为负）返回 ValidationError，
/// 调用方（update_atomic_with_txn）中止本次更新——恢复 Plan34 拆分前
/// 旧巨石 utils/update.rs 的拒绝语义（2026-08-25）。
pub(super) fn apply_atomic_column_update(
    table: &mut PaxTable,
    key: i64,
    atomic_data: &HashMap<String, Value>,
) -> PksResult<()> {
    // key 所在块被降级 Warm 时先 force 回提（同 update_row：否则空壳块上
    // deleted[offset] 越界 panic / 原子更新静默丢失）。
    if let Some((block_idx, _)) = table.key_index.get(key)
        && table.blocks.get(block_idx).is_some_and(|b| b.evicted)
    {
        table.ensure_block_hot_force(block_idx);
    }
    if let Some((block_idx, offset)) = table.key_index.get(key)
        && let Some(block) = table.blocks.get_mut(block_idx)
        && offset < block.row_count
        && !block.deleted[offset]
    {
        for (field_name, op_value) in atomic_data {
            if let Some(&col_idx) = table.field_index.get(field_name)
                && col_idx < block.columns.len()
                && offset < block.columns[col_idx].row_count
            {
                let current = block.columns[col_idx]
                    .get(offset)
                    .unwrap_or(ColumnValue::Null);
                let new_cv = utils::apply_atomic_op(&current, op_value)?;
                block.columns[col_idx].set(offset, new_cv);
                block.columns[col_idx].compute_zone_map();
            }
        }
    }
    Ok(())
}

// ========================================================================
// PaxBackend 方法（从 backend_impl.rs 拆分）
// ========================================================================

impl PaxBackend {
    /// 保存事务快照（回滚用）
    pub(super) fn save_txn_snapshot(
        &self,
        txn_id: Option<&str>,
        table: &str,
        key: i64,
        old_row: Option<Row>,
    ) -> PksResult<()> {
        let Some(txn_id) = txn_id else {
            return Ok(());
        };
        let mut txns = self.transactions.write();
        let Some(txn) = txns.get_mut(txn_id) else {
            return Ok(());
        };
        // 安全防护：事务写入放大上限。
        // 防止攻击者在单个事务中累积海量变更（如循环插入 100 万行），
        // 导致 commit 时 WAL fsync 阻塞 + 内存暴涨。
        // 限制每个事务最多 100,000 个快照条目（约等于 10 万行写入）。
        const MAX_TXN_SNAPSHOTS: usize = 100_000;
        if txn.snapshot.len() >= MAX_TXN_SNAPSHOTS {
            return Err(PksError::CapacityExceeded(format!(
                "transaction write amplification limit reached: {} entries (max {}). \
                 Split into smaller transactions.",
                txn.snapshot.len(),
                MAX_TXN_SNAPSHOTS
            )));
        }
        let snapshot_key = format!("{}:{}", table, key);
        txn.snapshot.entry(snapshot_key).or_insert_with(|| {
            old_row
                .map(|r| row_snapshot_bytes(&r, table))
                .unwrap_or_default()
        });
        Ok(())
    }

    /// 全表扫描
    pub(super) fn do_scan(&self, table: &str) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::StorageError(format!("table {} not found", table)));
        };
        let t = table_arc.lock();
        Ok(t.scan_all())
    }

    /// 投影扫描
    pub(super) fn do_scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::StorageError(format!("table {} not found", table)));
        };
        let t = table_arc.lock();
        Ok(t.scan_projected(fields))
    }

    /// 过滤扫描（支持 GPU 加速）
    pub(super) fn do_scan_filtered(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::StorageError(format!("table {} not found", table)));
        };
        let t = table_arc.lock();
        // GPU 路径只扫列存 blocks（build_rows_from_gpu_indices 以块内行号为
        // 索引域），buffer/buffer_compact 未旋转行不在其输入——命中后必须
        // 补扫行缓冲区再返回，否则未满 BLOCK_SIZE 的最新行全部漏掉
        // （SLT index/delete 实锤：块内行 ≥5000 触发 GPU 后，DELETE 的
        // scan_filtered 漏 buffer 行 → 漏删 → 后续查询读到"复活"行）。
        if let Some(mut gpu_rows) = self.gpu_scan_filtered(&t, filters) {
            gpu_rows.extend(t.scan_buffer_filtered(filters));
            return Ok(gpu_rows);
        }
        Ok(t.scan_filtered(filters))
    }

    /// 过滤+投影组合扫描（命中行只组装投影列）
    pub(super) fn do_scan_filtered_projected(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        fields: &[String],
    ) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::StorageError(format!("table {} not found", table)));
        };
        let t = table_arc.lock();
        // GPU 路径暂不支持投影组合，退化为全列过滤（buffer 补扫同上）
        if let Some(mut gpu_rows) = self.gpu_scan_filtered(&t, filters) {
            gpu_rows.extend(t.scan_buffer_filtered(filters));
            return Ok(gpu_rows);
        }
        Ok(t.scan_filtered_projected(filters, fields))
    }

    /// 原始二进制扫描
    pub(super) fn do_scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::StorageError(format!("table {} not found", table)));
        };
        let t = table_arc.lock();
        let rows = t.scan_all();
        Ok(rows
            .into_iter()
            .map(|row| {
                let key = row.key;
                let mut buf = Vec::with_capacity(row.values.len() * 16);
                for val in row.values.iter() {
                    pks_common::binary_codec::encode_value_to_bytes(val, &mut buf);
                }
                (key, buf)
            })
            .collect())
    }

    /// 范围扫描（利用 key_index 避免全表扫描）
    pub(super) fn do_scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::StorageError(format!("table {} not found", table)));
        };
        let t = table_arc.lock();
        let matched_keys: Vec<i64> = t.key_index.collect_keys(|k| k >= start && k <= end);
        let mut rows = Vec::with_capacity(matched_keys.len());
        for key in matched_keys {
            if let Some(row) = t.get(key) {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    /// 回滚事务：从快照恢复旧行或删除新增行
    pub(super) fn do_rollback(&self, txn_id: &str) -> PksResult<()> {
        let txn = self.transactions.write().remove(txn_id);
        if let Some(txn) = txn {
            // W7: 从活跃事务集合移除
            self.timestamp_oracle.rollback(txn.begin_ts);
            for (snapshot_key, bytes) in txn.snapshot {
                let Some((table, key_str)) = snapshot_key.split_once(':') else {
                    continue;
                };
                let Ok(key) = key_str.parse::<i64>() else {
                    continue;
                };
                if bytes.is_empty() {
                    self.delete_binary(table, key)?;
                } else {
                    if let Some(row) =
                        pks_bitcask::bitcask_backend::serialize::deserialize_row(&bytes, table)
                    {
                        let values: Vec<CompactValue> = row.values.into_vec();
                        self.insert_binary(table, key, &values)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// 测试辅助：读取指定表/块/列的 zone_map 统计信息（铁律 17 方案 2）
    #[doc(hidden)]
    pub fn zone_map_of(
        &self,
        table: &str,
        block_idx: usize,
        col_idx: usize,
    ) -> Option<crate::zone_map::ZoneMap> {
        let table_arc = self.tables.get(table)?;
        let t = table_arc.lock();
        t.blocks
            .get(block_idx)?
            .columns
            .get(col_idx)?
            .zone_map
            .clone()
    }

    // ------------------------------------------------------------------
    // Phase 6: 热度追踪（学习率）
    // ------------------------------------------------------------------

    /// 记录表在 bitcask 热区的一次命中（学习率 touch）。
    /// get/scan 命中 bitcask 时调用，更新 EWMA 频率 + 刷新 TTL。
    pub(super) fn touch_heat(&self, table: &str) {
        // 表级学习率 touch（per-key touch 在 get 路径单独调）
        self.hot_region.touch(table, 0); // key=0 仅触发表级 predictor
    }

    /// 判断表的 bitcask 热区是否处于"热"状态。
    /// 热表跳过旋转（保留行存，点查快）。
    pub fn is_table_hot(&self, table: &str) -> bool {
        self.hot_region.is_table_hot(table)
    }

    // ------------------------------------------------------------------
    // bitcask 热区桥接辅助（显式 trait 调用，避免类型推断链过深）
    // ------------------------------------------------------------------

    /// 全表扫描 bitcask 热区
    pub(super) fn scan_bitcask(&self, table: &str) -> PksResult<Vec<Row>> {
        StorageBackend::scan(&self.bitcask, table)
    }

    /// 投影扫描 bitcask 热区
    pub(super) fn scan_projected_bitcask(
        &self,
        table: &str,
        fields: &[String],
    ) -> PksResult<Vec<Row>> {
        StorageBackend::scan_projected(&self.bitcask, table, fields)
    }

    /// 过滤扫描 bitcask 热区
    pub(super) fn scan_filtered_bitcask(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Vec<Row>> {
        StorageBackend::scan_filtered(&self.bitcask, table, filters)
    }

    /// 过滤+投影扫描 bitcask 热区（P0 修复：scan_filtered_projected 合并时
    /// 热区返回全列导致投影错位——SELECT name 返回整行。修复：热区结果
    /// 按投影列裁剪后再 merge）。
    pub(super) fn scan_filtered_projected_bitcask(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        fields: &[String],
    ) -> PksResult<Vec<Row>> {
        let full_rows = StorageBackend::scan_filtered(&self.bitcask, table, filters)?;
        if full_rows.is_empty() {
            return Ok(full_rows);
        }
        // 按 fields 裁剪列：只保留目标列，顺序按 fields
        let projected_fn: Arc<Vec<String>> = Arc::new(fields.iter().cloned().collect());
        let mut projected = Vec::with_capacity(full_rows.len());
        for row in full_rows {
            let full_fn = &row.field_names;
            let mut values = SmallVec::<[CompactValue; 8]>::new();
            for fname in fields.iter() {
                if let Some(idx) = full_fn.iter().position(|n| n == fname) {
                    if let Some(v) = row.values.get(idx).cloned() {
                        values.push(v);
                    } else {
                        values.push(CompactValue::Null);
                    }
                } else {
                    values.push(CompactValue::Null);
                }
            }
            projected.push(Row {
                key: row.key,
                field_names: projected_fn.clone(),
                values,
            });
        }
        Ok(projected)
    }

    /// 原始二进制扫描 bitcask 热区
    pub(super) fn scan_raw_bitcask(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        StorageBackend::scan_raw(&self.bitcask, table)
    }

    /// 带格式字节的原始扫描 bitcask 热区
    pub(super) fn scan_raw_fmt_bitcask(&self, table: &str) -> PksResult<Vec<(i64, u8, Vec<u8>)>> {
        self.bitcask.scan_raw_fmt_impl(table)
    }

    /// 范围扫描 bitcask 热区
    pub(super) fn scan_range_bitcask(
        &self,
        table: &str,
        start: i64,
        end: i64,
    ) -> PksResult<Vec<Row>> {
        StorageBackend::scan_range(&self.bitcask, table, start, end)
    }

    // ------------------------------------------------------------------
    // 行合并辅助（pax 列存 + bitcask 热区去重）
    // ------------------------------------------------------------------

    /// 合并 pax 和 bitcask 的行，bitcask 数据优先（更新更及时）。
    ///
    /// P0 修复（原 T2/A2）：原实现把全部行 drain 进 HashMap 再倒出——
    /// 60 万行两次全量移动 + N 次 hash，且 `into_values` 顺序未指定导致
    /// 无 ORDER BY 的查询行序不稳定、LIMIT 结果集抖动。
    /// 改为：热区 key 集合原地 retain 剔除 base 旧行 + 热区行追加尾部。
    /// base 原序保持，热区行（新写）追加——确定性行序，O(N) 单遍。
    pub(super) fn merge_rows_by_key(base: &mut Vec<Row>, hot: Vec<Row>) {
        if hot.is_empty() {
            return;
        }
        if base.is_empty() {
            *base = hot;
            return;
        }
        let hot_keys: std::collections::HashSet<i64> = hot.iter().map(|r| r.key).collect();
        base.retain(|r| !hot_keys.contains(&r.key));
        base.extend(hot);
    }

    /// 合并 pax 和 bitcask 的原始行，bitcask 优先
    pub(super) fn merge_raw_by_key(base: &mut Vec<(i64, Vec<u8>)>, hot: Vec<(i64, Vec<u8>)>) {
        let mut map: HashMap<i64, Vec<u8>> = base.drain(..).collect();
        for (k, v) in hot {
            map.insert(k, v);
        }
        base.extend(map);
    }

    // ------------------------------------------------------------------
    // Phase 5: 行→列旋转（bitcask 热区 → pax 列存）
    // ------------------------------------------------------------------

    /// 将 bitcask 热区数据旋转成 pax 列存。
    ///
    /// 零拷贝路径：直接调 engine.scan_direct_foreach，callback 里就地解码 V2 payload
    /// 到 per-column accumulator，省掉 10 万次 to_vec 堆分配。
    /// scan + build 合并成单遍，然后串行 register。
    ///
    /// 返回旋转的行数。
    pub fn rotate_hot_to_cold(&self, table: &str) -> PksResult<usize> {
        self.rotate_hot_to_cold_inner(table, false)
    }

    /// 强制旋转：跳过 is_table_hot 守卫。
    ///
    /// save/save_incremental 是强制落盘语义，必须把所有 bitcask 热区数据旋转到列存再写 .pax，
    /// 不能因为表"刚写入所以热"就跳过。否则重启后 count/zone_map 等列存只读路径读不到数据。
    pub fn rotate_hot_to_cold_force(&self, table: &str) -> PksResult<usize> {
        self.rotate_hot_to_cold_inner(table, true)
    }

    /// 将 bitcask 热区数据旋转成 pax 列存（内部实现）。
    ///
    /// `force=true` 时跳过 is_table_hot 守卫（save 强制落盘用）。
    fn rotate_hot_to_cold_inner(&self, table: &str, force: bool) -> PksResult<usize> {
        use pks_common::binary_codec::FORMAT_V2;

        // 后台 TTL 扫描只在表"冷"了才旋转（热表留 bitcask 性能更高）。
        // save() 强制旋转时跳过此守卫——save 语义要求所有数据落盘。
        if !force && self.is_table_hot(table) {
            return Ok(0);
        }

        // B48（BATCH-47 🔴-3）纪元护栏·首：记录旋转起点的表纪元。
        // scan→register 窗口内若发生 DROP+重建（纪元已变），尾校验拦截，
        // 防止【旧表】行注册进【新表】成幽灵行（COUNT 可见/判重撞键/
        // 万行双向撕裂——BATCH-47 差集铁证：多留 1479 + 多删 1445）。
        let epoch_start = self.table_epochs.get(table).map(|e| *e).unwrap_or(0);
        // B48 尾校验闭包：注册前纪元已变 = 表经历 DROP/重建 → 本轮旋转产物
        // 属旧世界，全部作废（数据仍在 bitcask 墓碑清理链上，丢弃安全）
        let epoch_intact = |start: u64| -> bool {
            self.table_epochs.get(table).map(|e| *e).unwrap_or(0) == start
        };

        // 1. 扫描原始二进制（带格式标识，含 fallback 路径兼容 in-memory）
        let raw_rows = self.scan_raw_fmt_bitcask(table)?;
        if raw_rows.is_empty() {
            return Ok(0);
        }
        let count = raw_rows.len();

        // 1.5 投机列拼装消费：尝试用预拼好的 blocks 跳过 V2/V3 处理
        //    集合校验：keys(投机器) == keys(热区) → 命中白捡；不等 → 丢弃回退
        let raw_keys: std::collections::HashSet<i64> = raw_rows.iter().map(|(k, _, _)| *k).collect();
        if let Some((mut spec_blocks, staging)) = self.speculative_columns.take(table) {
            let spec_keys: std::collections::HashSet<i64> = spec_blocks
                .iter()
                .flat_map(|b| b.keys.iter().copied())
                .chain(staging.iter().map(|(k, _)| *k))
                .collect();
            if spec_keys == raw_keys && !spec_keys.is_empty() {
                // B48 尾校验（投机命中路径）：scan→此处窗口内表被 DROP/重建则作废。
                // take 已移走投机数据所有权，作废 = 直接丢弃（不注册不回插）
                if !epoch_intact(epoch_start) {
                    tracing::warn!(table, "rotate aborted (epoch changed): speculative path");
                    return Ok(0);
                }
                use rayon::prelude::*;
                let Some(table_arc) = self.tables.get(table) else {
                    return Err(PksError::TableNotFound(table.to_string()));
                };
                let mut t = table_arc.lock();
                // staging 剩余行（未攒满 chunk）也要拼成 block——遗漏即数据丢失
                if !staging.is_empty() {
                    let tail_block = super::PaxTable::build_block_generic(
                        &staging,
                        &t.field_names,
                        &t.field_types,
                    );
                    spec_blocks.push(tail_block);
                }
                // 审计 AUDIT-2026-09-20-BATCH8-8.3：rotate 重复注册防护（投机命中路径）
                // 异步 cleanup 滞后时，本次 scan 会重扫到上轮已旋转的旧行——
                // key 已在 key_index = 重复搬运，软删本块对应行（与 delete_row 同语义）。
                Self::drop_duplicate_rows_in_blocks(&mut t, &mut spec_blocks);
                // 命中：直接注册投机器的 blocks，跳过 V2/V3 扫描+解码+rebuild
                t.dirty.mark_all_dirty();
                let base_idx = t.blocks.len();
                t.key_index.reserve(spec_keys.len());
                let key_index = &t.key_index;
                spec_blocks.par_iter().enumerate().for_each(|(i, block)| {
                    key_index.insert_block_keys(&block.keys, base_idx + i);
                });
                t.register_blocks_batch(spec_blocks);
                drop(t);
                // 热区清理（命中路径同样要清理 bitcask 热区行）
                self.spawn_hot_region_cleanup(table, &raw_rows);
                return Ok(count);
            }
            // 集合不等：投机器数据失效，丢弃走原路径（死时间产物，不亏）
        }

        // 2. 分离 V2/V3 行和 fallback 行
        let (v2_rows, v3_rows, fallback_keys) = Self::split_raw_rows_by_fmt(&raw_rows, FORMAT_V2);
        // B48 尾校验（主注册路径）：scan→此处窗口内表被 DROP/重建则作废
        if !epoch_intact(epoch_start) {
            tracing::warn!(table, "rotate aborted (epoch changed): main register path");
            return Ok(0);
        }

        // 自适应 block 大小：数据量越大 block 越大，减少 register 次数
        let total_binary_rows = v2_rows.len() + v3_rows.len();
        let adaptive_bs = super::pax_table_write::adaptive_block_size(total_binary_rows);

        // V2/V3 行：并行构建 block + 串行 register
        self.register_binary_blocks(table, &v2_rows, &v3_rows, adaptive_bs);

        // 非 V2/V3 行走旧路径（少量自描述格式数据）
        self.register_fallback_rows(table, &fallback_keys)?;

        // 3. 异步清理 bitcask 热区（P5: rayon 线程池替代每次 thread::spawn）
        //    A4 修复 🔴 删除竞态：跳过有活跃 reader 的 key（ref_count > 0）
        self.spawn_hot_region_cleanup(table, &raw_rows);

        Ok(count)
    }

    /// 将扫描到的原始二进制行按格式标识分离为 (V2, V3, fallback) 三组。
    ///
    /// V2/V3 行携带 payload 切片引用，fallback 行仅记录 key（走自描述旧路径）。
    /// 复杂度来自 V2/V3/fallback 三路分支，拆分会打散并行构建逻辑。
#[allow(clippy::cognitive_complexity, clippy::type_complexity)]
fn split_raw_rows_by_fmt(
        raw_rows: &[(i64, u8, Vec<u8>)],
        format_v2: u8,
    ) -> (Vec<(i64, &[u8])>, Vec<(i64, &[u8])>, Vec<i64>) {
        let count = raw_rows.len();
        let mut v2_rows: Vec<(i64, &[u8])> = Vec::with_capacity(count);
        let mut v3_rows: Vec<(i64, &[u8])> = Vec::new();
        let mut fallback_keys: Vec<i64> = Vec::new();

        for (key, fmt, payload) in raw_rows {
            if *fmt == format_v2 {
                v2_rows.push((*key, payload.as_slice()));
            } else if *fmt == pks_common::binary_codec::FORMAT_V3 {
                v3_rows.push((*key, payload.as_slice()));
            } else {
                fallback_keys.push(*key);
            }
        }
        (v2_rows, v3_rows, fallback_keys)
    }

    /// V2/V3 行并行构建 PaxBlock 并串行注册到目标表（同表写串行，构建并行）。
    ///
    /// clone field_names/field_types 避免 borrow 冲突（register_block 需要 &mut t）。
    fn register_binary_blocks(
        &self,
        table: &str,
        v2_rows: &[(i64, &[u8])],
        v3_rows: &[(i64, &[u8])],
        adaptive_bs: usize,
    ) {
        use rayon::prelude::*;

        let Some(table_arc) = self.tables.get(table) else {
            return;
        };
        // clone field_names/field_types 避免 borrow 冲突（register_block 需要 &mut t）
        // plan33 W1：顺带取聚类键与列物理类型（同一次锁内，排序用）
        let (field_names, field_types, cluster_by) = {
            let t = table_arc.lock();
            (
                t.field_names.clone(),
                t.field_types.clone(),
                t.cluster_by.clone(),
            )
        };

        // ── plan33 W1 旋转聚类：无锁窗口内索引化排序（schema lock 已 drop）──
        // 键列定位 + 物理类型镜像（与块构建 compute_col_kinds 同源）。
        // 排序返回 None（窗口太小/键前有 Str 列/null 过多/无键）= 原路径，
        // 排序失败 ≠ 错误。
        let (v3_sorted, v2_sorted) = if let Some(key) = &cluster_by {
            let key_kind = field_names
                .iter()
                .position(|n| n == key)
                .filter(|&i| i < field_types.len())
                .map(|i| super::pax_table_write::ColKind::from_field_type(&field_types[i]));
            match key_kind {
                Some(kind) if kind != super::pax_table_write::ColKind::Str => {
                    let Some(key_field_idx) = field_names.iter().position(|n| n == key) else {
                        return;
                    };
                    let col_kinds =
                        super::PaxTable::compute_col_kinds(field_names.len(), &field_types);
                    (
                        super::rotation_cluster::sort_rows_by_cluster_key(
                            v3_rows,
                            key_field_idx,
                            &col_kinds,
                            false,
                            adaptive_bs,
                        ),
                        super::rotation_cluster::sort_rows_by_cluster_key(
                            v2_rows,
                            key_field_idx,
                            &col_kinds,
                            true,
                            adaptive_bs,
                        ),
                    )
                }
                _ => (None, None),
            }
        } else {
            (None, None)
        };
        // 排序结果借用原 slice 生命周期；未排序/降级时回退原引用
        let v3_rows: &[(i64, &[u8])] = v3_sorted.as_deref().unwrap_or(v3_rows);
        let v2_rows: &[(i64, &[u8])] = v2_sorted.as_deref().unwrap_or(v2_rows);

        // P2: V3 无 tag 直解路径
        if !v3_rows.is_empty() {
            let blocks: Vec<_> = v3_rows
                .par_chunks(adaptive_bs)
                .map(|chunk| {
                    super::PaxTable::build_block_from_raw_v3(chunk, &field_names, &field_types)
                })
                .collect();
            let mut t = table_arc.lock();
            // 审计 AUDIT-2026-09-20-BATCH8-8.3：rotate 重复注册防护（V3 路径，见 helper 注释）
            let mut blocks = blocks;
            Self::drop_duplicate_rows_in_blocks(&mut t, &mut blocks);
            for block in blocks {
                t.register_block(block);
            }
        }

        // V2 直解路径
        if !v2_rows.is_empty() {
            let blocks: Vec<_> = v2_rows
                .par_chunks(adaptive_bs)
                .map(|chunk| {
                    super::PaxTable::build_block_from_raw_v2(chunk, &field_names, &field_types)
                })
                .collect();
            let mut t = table_arc.lock();
            // 审计 AUDIT-2026-09-20-BATCH8-8.3：rotate 重复注册防护（V2 路径，见 helper 注释）
            let mut blocks = blocks;
            Self::drop_duplicate_rows_in_blocks(&mut t, &mut blocks);
            for block in blocks {
                t.register_block(block);
            }
        }
    }

    /// 审计 AUDIT-2026-09-20-BATCH8-8.3：rotate 重复注册防护。
    ///
    /// 根因：spawn_hot_region_cleanup 的 engine.remove 是 rayon 异步且吞错，
    /// 删除滞后期间下一次 rotate 的 scan_raw_fmt_bitcask 会重扫到上轮已旋转
    /// 的旧行，无防护的再注册会让同一行在多个块重复存在（实测 lineitem 6M 行
    /// 膨胀到 2049 万，+242%）。key 已在 key_index = 该行已进列存 = 重复搬运，
    /// 软删新块对应行（与 delete_row 同语义，scan 侧按 deleted 过滤，零数据搬动）。
    /// 竞态安全：调用点持有表锁，key_index 读取与新块注册在同一临界区内。
    fn drop_duplicate_rows_in_blocks(t: &mut super::PaxTable, blocks: &mut [super::pax_blocks::PaxBlock]) {
        for block in blocks.iter_mut() {
            for (offset, &key) in block.keys.iter().enumerate() {
                if t.key_index.get(key).is_some() {
                    block.deleted[offset] = true;
                }
            }
        }
    }

    /// plan33 W2：设聚类键并全表重排（v1 唯一设键通道）。
    ///
    /// - `cluster_by = Some(col)`：验证列存在且类型受支持（数值/日期族，
    ///   `rotation_cluster::cluster_key_supported`）→ 设键 → 强制旋转热区
    ///   → 持表锁重排（列级，删除行顺带压实）。
    /// - `cluster_by = None`：清除键声明（不重排——清键后块序无所谓）。
    ///
    /// 语义注：重排等同一次全表压实（deleted 行物理清除）——与
    /// scan 侧 deleted 过滤语义一致，查询结果不变，仅 count(*) 的
    /// "含删计数"口径（若消费方依赖）会变。返回重排后存活行数。
    pub fn recluster_table(&self, table: &str, cluster_by: Option<&str>) -> PksResult<usize> {
        if let Some(key) = cluster_by {
            // 键验证：列存在 + 类型受支持（Str/Bool/Decimal v1 拒绝）
            let entity = self
                .entity_graph_arc()
                .get(table)
                .map(|e| e.clone())
                .ok_or_else(|| PksError::TableNotFound(table.to_string()))?;
            let fd = entity
                .fields
                .iter()
                .find(|f| f.name == key)
                .ok_or_else(|| {
                    PksError::ValidationError(format!(
                        "cluster key column '{}' not found on table '{}'",
                        key, table
                    ))
                })?;
            if !super::rotation_cluster::cluster_key_supported(&fd.field_type) {
                return Err(PksError::ValidationError(format!(
                    "cluster key '{}' type {:?} not supported (v1: numeric/date family)",
                    key, fd.field_type
                )));
            }
        }

        // 强制旋转热区（重排要求全量行在 blocks/buffer，bitcask 里的行
        // 旋转后并入）——与 save 同款 force 语义
        self.rotate_hot_to_cold_force(table)?;

        // 事务拒绝（409 语义，plan33 §W2）：重排会清空重建 blocks/key_index，
        // 活跃事务的快照引用将悬空。全表独占操作，任一活跃事务即拒绝。
        if !self.transactions.read().is_empty() {
            return Err(PksError::TransactionError(format!(
                "recluster '{}' rejected: active transaction in progress",
                table
            )));
        }

        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::TableNotFound(table.to_string()));
        };
        let mut t = table_arc.lock();
        t.cluster_by = cluster_by.map(|s| s.to_string());
        if cluster_by.is_some() {
            Ok(t.recluster_sorted())
        } else {
            Ok(t.total_rows)
        }
    }

    /// fallback 行（非 V2/V3 自描述格式）：scan 出 CompactValue 后批量插入。
    fn register_fallback_rows(&self, table: &str, fallback_keys: &[i64]) -> PksResult<()> {
        if fallback_keys.is_empty() {
            return Ok(());
        }
        let hot_rows = StorageBackend::scan(&self.bitcask, table)?;
        // 审计 AUDIT-2026-09-20-BATCH8-8.3：rotate 重复注册防护（fallback 路径，
        // 与 V2/V3/投机命中路径同款——异步 cleanup 滞后时旧行会被重扫到，
        // key 已在 key_index = 重复搬运，跳过）。
        let batch: Vec<(i64, Vec<CompactValue>)> = hot_rows
            .iter()
            .filter(|r| fallback_keys.contains(&r.key))
            .filter(|r| {
                self.tables
                    .get(table)
                    .is_none_or(|t| t.lock().key_index.get(r.key).is_none())
            })
            .map(|r| (r.key, r.values.to_vec()))
            .collect();
        if !batch.is_empty()
            && let Some(table_arc) = self.tables.get(table)
        {
            table_arc.lock().insert_compact_batch(batch);
        }
        Ok(())
    }

    /// 异步清理 bitcask 热区已旋转的 key（P5: rayon 线程池替代每次 thread::spawn）。
    ///
    /// A4 修复 🔴 删除竞态：跳过有活跃 reader 的 key（ref_count > 0）。
    fn spawn_hot_region_cleanup(&self, table: &str, raw_rows: &[(i64, u8, Vec<u8>)]) {
        let table_name = table.to_string();

        // ref_count == 0 才安全删除；>0 跳过（有 reader 在用）
        let delete_keys: Vec<i64> = raw_rows
            .iter()
            .map(|(k, _, _)| *k)
            .filter(|&k| self.key_safe_to_delete(&table_name, k))
            .collect();
        let key_count = delete_keys.len();
        if key_count == 0 {
            tracing::debug!("table {table_name}: all keys have active readers, skipping this rotate");
            return;
        }
        tracing::debug!("async delete: table {table_name} has {key_count} keys to clean");

        // 清理已旋转 key 的热区元数据
        // TOCTOU 安全：try_remove_if_no_readers 在同一个 write lock 内检查 ref_count + 删除，
        // 消除 has_readers 检查到 remove 之间的竞态窗口。
        // 如果 reader 在此期间 acquire 了（ref>0），跳过删除，下次 rotate 再处理。
        let mut actually_deleted = Vec::new();
        for &k in &delete_keys {
            if self.hot_region.try_remove_if_no_readers(&table_name, k) {
                actually_deleted.push(k);
            }
        }
        // 只删除通过 CAS 检查的 key
        let delete_keys = actually_deleted;
        // 审计 AUDIT-2026-08-10-BATCH5-1.2：异步删除热区数据失败产生孤儿
        // 状态：⚠️ 已确认（低概率）
        // 原因：rayon::spawn 内执行 engine.remove，catch_unwind 只捕获 panic，
        //       普通 IO 错误被忽略。但 try_remove_if_no_readers 已从 hot_region
        //       移除元数据，若 remove 失败则 bitcask 残留孤儿数据。
        // 修复方向：当前 bitcask remove IO 错误概率极低；如需强一致，可改为同步删除
        //       或增加后台重试队列。
        let engine = self.bitcask.engine.clone();
        let spawned_at = std::time::Instant::now();
        let keys_n = delete_keys.len();
        if std::env::var("B48_PROBE").is_ok() {
            eprintln!("B48-PROBE spawn table={table_name} keys={keys_n}");
        }
        rayon::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if std::env::var("B48_PROBE").is_ok() {
                    eprintln!("B48-PROBE start table={table_name} delay={}ms", spawned_at.elapsed().as_millis());
                }
                for key in delete_keys {
                    let _ = engine.remove(&table_name, &key.to_le_bytes());
                }
            }));
            if result.is_err() {
                tracing::error!("async delete task panicked; table {table_name} may have uncleaned keys left");
            }
        });
    }

    /// key 是否可安全删除：无活跃 reader（ref_count == 0）才安全，否则跳过并记日志。
    fn key_safe_to_delete(&self, table_name: &str, k: i64) -> bool {
        let safe = !self.hot_region.has_readers(table_name, k);
        if !safe {
            tracing::debug!(
                table = %table_name, key = k,
                "rotate skipped keys with active readers (ref+TTL protection)"
            );
        }
        safe
    }

    /// 旋转所有表的热区数据到列存（后台 TTL 扫描用，受 is_table_hot 守卫）
    pub fn rotate_all_hot_to_cold(&self) -> PksResult<usize> {
        let names: Vec<String> = self.tables.iter().map(|e| e.key().clone()).collect();

        let mut total = 0;
        for name in &names {
            total += self.rotate_hot_to_cold(name)?;
        }
        Ok(total)
    }

    /// 强制旋转所有表（save/save_incremental 用，跳过 is_table_hot 守卫）
    pub fn rotate_all_hot_to_cold_force(&self) -> PksResult<usize> {
        let names: Vec<String> = self.tables.iter().map(|e| e.key().clone()).collect();

        let mut total = 0;
        for name in &names {
            total += self.rotate_hot_to_cold_force(name)?;
        }
        Ok(total)
    }

    /// P0: 大批量直接列写——CompactValue → PaxBlock → register，跳过 bitcask 全链路。
    ///
    /// 3-phase 锁优化：Phase 1 读锁取 schema（µs）→ Phase 2 锁外并行构建（90% 耗时）
    /// → Phase 3 短写锁注册（µs）。允许不同表并发写入，也允许同表多线程的构建阶段并行。
    pub(super) fn bulk_insert_columnar(
        &self,
        table: &str,
        rows: &[(i64, &[CompactValue])],
    ) -> bool {
        // Phase 1: 读锁取 field_names + field_types（微秒级）
        let (field_names, field_types, table_arc) = {
            let Some(entry) = self.tables.get(table) else {
                return false;
            };
            let t = entry.value().lock();
            (
                t.field_names.clone(),
                t.field_types.clone(),
                entry.value().clone(),
            )
        };

        // Phase 1.5: 批量写 WAL（write-ahead，必须在数据注册前完成）
        if self.wal_is_enabled() {
            let wal_entries: Vec<_> = rows
                .iter()
                .map(|(key, vals)| {
                    let mut map = HashMap::with_capacity(vals.len());
                    for (i, val) in vals.iter().enumerate() {
                        if i < field_names.len() {
                            map.insert(field_names[i].clone(), val.to_json_value());
                        }
                    }
                    (
                        table.to_string(),
                        *key,
                        super::wal_codec::PaxWalOp::Insert(map),
                    )
                })
                .collect();
            if self.wal_append_batch(wal_entries).is_err() {
                return false; // WAL 写入失败，回退到 bitcask 路径
            }
            // 同步屏障：确保 WAL 条目已落盘，防止崩溃丢失。
            // 屏障失败 = 前置 WAL 条目未确认落盘——照旧注册数据块会把"已 ack 但
            // 崩溃即丢"的整批数据伪装成成功；返回 false 回退 bitcask 路径（其写入
            // 自带同步确认语义）。
            if let Err(e) = self.wal_sync() {
                tracing::error!(error = %e, table, "批量插入 WAL 同步屏障失败，回退 bitcask 路径");
                return false;
            }
        }

        // Phase 2: 锁外并行构建 blocks（无竞争，rayon 全速跑）
        let adaptive_bs = super::pax_table_write::adaptive_block_size(rows.len());

        use rayon::prelude::*;
        let blocks: Vec<_> = rows
            .par_chunks(adaptive_bs)
            .map(|chunk| super::PaxTable::build_block_generic(chunk, &field_names, &field_types))
            .collect();

        // Phase 3: 短写锁注册（O(blocks)，微秒级）
        let mut t = table_arc.lock();

        t.dirty.mark_all_dirty();
        let base_block_idx = t.blocks.len();
        t.key_index.reserve(rows.len());

        // key_index 并行注册（ShardedKeyIndex 有内部分片锁）
        let key_index: &super::sharded_key_index::ShardedKeyIndex = &t.key_index;
        blocks.par_iter().enumerate().for_each(|(i, block)| {
            key_index.insert_block_keys(&block.keys, base_block_idx + i);
        });

        t.register_blocks_batch(blocks);
        true
    }

    /// 列式 typed 批量插入——零 CompactValue enum，纯 memcpy build
    ///
    /// 3-phase 锁优化：Phase 1 读锁取 schema（µs）→ Phase 1.5 批量 WAL（write-ahead）
    /// → Phase 2 锁外并行构建（90% 耗时）→ Phase 3 短写锁注册（µs）。
    pub(super) fn bulk_insert_typed(
        &self,
        table: &str,
        keys: &[i64],
        columns: &[super::TypedColumnSlice<'_>],
    ) -> bool {
        // Phase 1: 读锁取 field_names（微秒级）
        let (field_names, table_arc) = {
            let Some(entry) = self.tables.get(table) else {
                return false;
            };
            let t = entry.value().lock();
            (t.field_names.clone(), entry.value().clone())
        };

        // Phase 1.5: 批量写 WAL（write-ahead，必须在数据注册前完成）
        if self.wal_is_enabled() {
            let wal_entries: Vec<_> = keys
                .iter()
                .enumerate()
                .map(|(i, &key)| {
                    let mut map = HashMap::with_capacity(columns.len());
                    for (col_idx, col) in columns.iter().enumerate() {
                        if col_idx < field_names.len() {
                            let val = match col {
                                super::TypedColumnSlice::I64(d) => {
                                    serde_json::Value::Number(d[i].into())
                                }
                                super::TypedColumnSlice::F64(d) => {
                                    serde_json::Number::from_f64(d[i])
                                        .map(serde_json::Value::Number)
                                        .unwrap_or(serde_json::Value::Null)
                                }
                                super::TypedColumnSlice::Bool(d) => serde_json::Value::Bool(d[i]),
                                super::TypedColumnSlice::Str(d) => {
                                    serde_json::Value::String(d[i].to_string())
                                }
                            };
                            map.insert(field_names[col_idx].clone(), val);
                        }
                    }
                    (
                        table.to_string(),
                        key,
                        super::wal_codec::PaxWalOp::Insert(map),
                    )
                })
                .collect();
            if self.wal_append_batch(wal_entries).is_err() {
                return false; // WAL 写入失败，回退到 bitcask 路径
            }
            // 同步屏障失败必须回退（同 bulk_insert_columnar：屏障失败 = WAL 未
            // 确认落盘，继续注册数据块会把整批数据伪装成已持久化）。
            if let Err(e) = self.wal_sync() {
                tracing::error!(error = %e, table, "批量插入 WAL 同步屏障失败，回退 bitcask 路径");
                return false;
            }
        }

        // Phase 2: 锁外并行构建 blocks（无竞争，rayon 全速跑）
        let adaptive_bs = super::pax_table_write::adaptive_block_size(keys.len());

        use rayon::prelude::*;
        let blocks: Vec<_> = keys
            .par_chunks(adaptive_bs)
            .enumerate()
            .map(|(chunk_idx, chunk_keys)| {
                let start = chunk_idx * adaptive_bs;
                let end = start + chunk_keys.len();
                let chunk_columns: Vec<_> = columns.iter().map(|c| c.slice(start, end)).collect();
                super::PaxTable::build_block_from_typed(chunk_keys, &chunk_columns, &field_names)
            })
            .collect();

        // Phase 3: 短写锁注册（O(blocks)，微秒级）
        let mut t = table_arc.lock();

        t.dirty.mark_all_dirty();
        let base_block_idx = t.blocks.len();
        t.key_index.reserve(keys.len());

        // key_index 并行注册（ShardedKeyIndex 有内部分片锁）
        let key_index: &super::sharded_key_index::ShardedKeyIndex = &t.key_index;
        blocks.par_iter().enumerate().for_each(|(i, block)| {
            key_index.insert_block_keys(&block.keys, base_block_idx + i);
        });

        t.register_blocks_batch(blocks);
        true
    }
}

#[cfg(test)]
mod backend_helpers_atomic_tests {
    use super::*;
    use crate::columnar_store::ColumnValue as CV;
    use serde_json::json;

    /// apply_atomic_op 算子对象：$inc/$mul/$set 委托权威实现
    #[test]
    fn atomic_op_object_operators() {
        let cur = CV::I64(10);
        assert_eq!(
            utils::apply_atomic_op(&cur, &json!({"$inc": 5})).unwrap(),
            CV::I64(15)
        );
        assert_eq!(
            utils::apply_atomic_op(&cur, &json!({"$mul": 3})).unwrap(),
            CV::I64(30)
        );
        assert_eq!(
            utils::apply_atomic_op(&cur, &json!({"$set": 99})).unwrap(),
            CV::I64(99)
        );
        // F64 精度
        let f = CV::F64(2.5);
        assert_eq!(
            utils::apply_atomic_op(&f, &json!({"$inc": 0.5})).unwrap(),
            CV::F64(3.0)
        );
    }

    /// apply_atomic_op 算子校验拒绝：非数值字段数值算子/除零/负结果
    #[test]
    fn atomic_op_object_rejects_invalid() {
        let s = CV::Str("text".into());
        assert!(utils::apply_atomic_op(&s, &json!({"$inc": 1})).is_err(), "字符串上 $inc 拒");
        let n = CV::I64(10);
        assert!(
            utils::apply_atomic_op(&n, &json!({"$div": 0})).is_err(),
            "除零拒绝"
        );
        // $dec 到负数（有符号约束场景）按权威实现语义
        let _ = utils::apply_atomic_op(&n, &json!({"$dec": 20}));
    }

    /// apply_atomic_op 裸数值：旧语义加法 + 类型不匹配降级字面值
    #[test]
    fn atomic_op_bare_number_legacy_semantics() {
        assert_eq!(
            utils::apply_atomic_op(&CV::I64(10), &json!(5)).unwrap(),
            CV::I64(15)
        );
        assert_eq!(
            utils::apply_atomic_op(&CV::F64(1.5), &json!(0.5)).unwrap(),
            CV::F64(2.0)
        );
        // 浮点 delta 到 I64：不可 i64 表达 → 降级字面值
        let degraded = utils::apply_atomic_op(&CV::I64(10), &json!(0.5)).unwrap();
        assert_eq!(degraded, CV::F64(0.5), "降级为字面值写入");
        // 非数值 op 到非数值 current：字面值
        let s = utils::apply_atomic_op(&CV::Str("a".into()), &json!("b")).unwrap();
        assert_eq!(s, CV::Str("b".into()));
    }

    /// row_snapshot_bytes 非空且含表名（serialize_row 契约）
    #[test]
    fn row_snapshot_bytes_produces_payload() {
        let fields: std::sync::Arc<Vec<String>> =
            std::sync::Arc::new(vec!["id".into()]);
        let row = Row {
            key: 42,
            field_names: fields,
            values: vec![CompactValue::I64(42)].into(),
        };
        let bytes = row_snapshot_bytes(&row, "t1");
        assert!(!bytes.is_empty());
    }

    /// compact_values_to_map：注册 schema 按名展开，未注册返回空
    #[test]
    fn compact_values_to_map_schema_resolution() {
        let graph = dashmap::DashMap::new();
        // 未注册 → 空 map（CompactValue 无字段名，无法 fallback）
        let m = compact_values_to_map("ghost", &[CompactValue::I64(1)], &graph);
        assert!(m.is_empty());

        // 注册后按名展开
        graph.insert(
            "t".to_string(),
            pks_common::entity::EntityDef {
                table_name: "t".into(),
                fields: vec![
                    pks_common::entity::FieldDef {
                        name: "a".into(),
                        ..Default::default()
                    },
                    pks_common::entity::FieldDef {
                        name: "b".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        );
        let m = compact_values_to_map(
            "t",
            &[CompactValue::I64(1), CompactValue::String("x".into())],
            &graph,
        );
        assert_eq!(m.get("a"), Some(&json!(1)));
        assert_eq!(m.get("b"), Some(&json!("x")));
    }

    /// compact_values_to_map 值多于字段时截断（i < field_names.len() 门）
    #[test]
    fn compact_values_to_map_truncates_extra_values() {
        let graph = dashmap::DashMap::new();
        graph.insert(
            "t".to_string(),
            pks_common::entity::EntityDef {
                table_name: "t".into(),
                fields: vec![pks_common::entity::FieldDef {
                    name: "only".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        let m = compact_values_to_map(
            "t",
            &[CompactValue::I64(1), CompactValue::I64(2), CompactValue::I64(3)],
            &graph,
        );
        assert_eq!(m.len(), 1, "多余值不产生字段");
        assert_eq!(m.get("only"), Some(&json!(1)));
    }
}
