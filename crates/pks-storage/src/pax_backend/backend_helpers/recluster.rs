use super::*;
impl PaxBackend {
    /// V2/V3 行并行构建 PaxBlock 并串行注册到目标表（同表写串行，构建并行）。
    ///
    /// clone field_names/field_types 避免 borrow 冲突（register_block 需要 &mut t）。
    pub(crate) fn register_binary_blocks(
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
/// 审计 AUDIT-2026-09-20-BATCH8-8.3：rotate 重复 key 归并——**旧让位新**。
///
/// 背景（原版缺陷，2026-10-03 修复）：原实现"key 已在 key_index → 软删**新**
/// 行"，对两类场景一刀切错了半边：
/// 1. **重扫场景**（原防御目标）：spawn_hot_region_cleanup 滞后期间，下轮
///    rotate 重扫到上轮已旋转旧行——旧/新行是**同一份数据**，谁活都对；
/// 2. **热区新版本场景**（原版净丢更新）：冷区旧版 + 热区新版（UPDATE 重
///    定向写入）→ 原版软删新版、cleanup 再删热区 → **两版皆失**（实测
///    `hot_redirect_diag_tests.rs`：save/reopen 后 get 返回 None）。
///
/// 统一语义：热区行永远是该 key 的**最新版本**（读路径热区优先、写路径
/// 热区覆盖的既定约定）→ 注册时 key 冲突 = 软删**旧块行**，新行接管
/// key_index。重扫场景下旧块行软删（值与新行相同，数据无损；空间由
/// batch-4/5 compaction 与 delete_row 同生命周期回收）。
/// 竞态安全：调用点持有表锁，key_index 读取/写入与块注册在同一临界区内。
pub(crate) fn drop_duplicate_rows_in_blocks(
    t: &mut super::PaxTable,
    blocks: &mut [crate::pax_backend::pax_blocks::PaxBlock],
) {
    // 先收集新行 key 集（借用分割：blocks 迭代与 t 可变操作分开）
    let new_keys: Vec<i64> = blocks.iter().flat_map(|b| b.keys.iter().copied()).collect();
    // 旧让位：软删 key_index 中已存在的旧行（值被同 key 新行取代）
    for &key in &new_keys {
        if let Some((old_block, old_off)) = t.key_index.get(key) {
            if let Some(block) = t.blocks.get_mut(old_block) {
                if old_off < block.deleted.len() && !block.deleted[old_off] {
                    block.deleted[old_off] = true;
                    t.block_dirty.mark_block_dirty(old_block);
                }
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

    /// 压实（跨批次全局有序）：按**主键**把全表冷区重排成一个全局不重叠的 sorted run。
    ///
    /// 与 `recluster_table(Some(col))`（按命名列聚类）对称，但排序键是行主键本身，
    /// 无需 DDL、无需 `cluster_by` 列声明。写路径 `sort_cold_flush_by_pk` 只保证
    /// 块内有序 + 同批次块间不重叠；本方法是把多批次 sorted run 归并成全局一个的
    /// 「压实」动作——zone_map 跨块剪枝彻底生效 + 全表可块内二分。
    ///
    /// 实现：强制旋转热区（全量行并入冷区）→ 拒绝活跃事务（409 语义）→ 持表锁调
    /// `PaxTable::recluster_sorted_by_pk`。返回存活行数。
    pub fn recluster_table_by_pk(&self, table: &str) -> PksResult<usize> {
        // 强制旋转热区（重排要求全量行在 blocks/buffer，bitcask 里的行
        // 旋转后并入）——与 save 同款 force 语义
        self.rotate_hot_to_cold_force(table)?;

        // 事务拒绝（409 语义，plan33 §W2）：重排会清空重建 blocks/key_index，
        // 活跃事务的快照引用将悬空。全表独占操作，任一活跃事务即拒绝。
        if !self.transactions.read().is_empty() {
            return Err(PksError::TransactionError(format!(
                "recluster_table_by_pk '{}' rejected: active transaction in progress",
                table
            )));
        }

        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::TableNotFound(table.to_string()));
        };
        let mut t = table_arc.lock();
        Ok(t.recluster_sorted_by_pk())
    }

    /// fallback 行（非 V2/V3 自描述格式）：scan 出 CompactValue 后批量插入。
    pub(crate) fn register_fallback_rows(
        &self,
        table: &str,
        fallback_keys: &[i64],
    ) -> PksResult<()> {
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
    /// P0: 大批量直接列写——CompactValue → PaxBlock → register，跳过 bitcask 全链路。
    ///
    /// 3-phase 锁优化：Phase 1 读锁取 schema（µs）→ Phase 2 锁外并行构建（90% 耗时）
    /// → Phase 3 短写锁注册（µs）。允许不同表并发写入，也允许同表多线程的构建阶段并行。
    pub(crate) fn bulk_insert_columnar(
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
                tracing::error!(error = %e, table, "batch insert WAL sync barrier failed, falling back to bitcask path");
                return false;
            }
        }

        // Phase 2: 锁外并行构建 blocks（无竞争，rayon 全速跑）
        //
        // ── 冷区下刷「主键升序」开关（默认关）──
        // 与 rotate 路径同语义：`sort_cold_flush_by_pk` 时先把 (key, row) 向量按
        // 主键升序重排，再交给 par_chunks 顺序切块 ⇒ 块内非降 + 块区间不重叠。
        // **这里只拷 24B/行的胖指针元组**，`Vec<CompactValue>` 的堆内存不搬。
        // 放在 WAL 之后：WAL 条目自带 key，重排不影响 replay 语义。
        let rows_sorted = if self.sort_cold_flush_by_pk() {
            let mut s: Vec<(i64, &[CompactValue])> = rows.to_vec();
            s.sort_unstable_by_key(|(k, _)| *k);
            Some(s)
        } else {
            None
        };
        let rows: &[(i64, &[CompactValue])] = rows_sorted.as_deref().unwrap_or(rows);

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
    pub(crate) fn bulk_insert_typed(
        &self,
        table: &str,
        keys: &[i64],
        columns: &[crate::pax_backend::TypedColumnSlice<'_>],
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
                                crate::pax_backend::TypedColumnSlice::I64(d) => {
                                    serde_json::Value::Number(d[i].into())
                                }
                                crate::pax_backend::TypedColumnSlice::F64(d) => {
                                    serde_json::Number::from_f64(d[i])
                                        .map(serde_json::Value::Number)
                                        .unwrap_or(serde_json::Value::Null)
                                }
                                crate::pax_backend::TypedColumnSlice::Bool(d) => {
                                    serde_json::Value::Bool(d[i])
                                }
                                crate::pax_backend::TypedColumnSlice::Str(d) => {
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
                tracing::error!(error = %e, table, "batch insert WAL sync barrier failed, falling back to bitcask path");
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
