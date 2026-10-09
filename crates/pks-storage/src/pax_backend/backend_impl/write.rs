//! write 域方法体（自 backend_impl.rs 抽壳下沉，方法体 1:1）。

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

/// V3 布局配对判定（与 executor `v3_layout_compatible` + bitcask `hashmap_to_row`
/// 的 F64 矫正同源）：bitcask 序列化 encode 按值运行时类型写裸字节、decode 按
/// schema FieldType 读（`fast_scan_values_v3`），布局不一致即数据错位（如 String
/// 写进 I64 列：encode 4B len+bytes，decode 读 8B 定长）。故仅当每个 schema 字段
/// 的运行时值与 schema 类型布局一致，才允许本行走 bitcask V3；否则须回落 pax
/// `insert_row` 原样保留（与 executor `persist_insert_batch` 的「降级走 pax buffer
/// JSON 对类型不匹配原样保留」契约一致）。
fn values_v3_layout_compatible(
    field_names: &[String],
    field_types: &[pks_common::entity::FieldType],
    values: &std::collections::HashMap<String, Value>,
) -> bool {
    use pks_common::entity::FieldType;
    use pks_common::value::CompactValue;
    for (i, fname) in field_names.iter().enumerate() {
        let Some(ft) = field_types.get(i) else {
            continue;
        };
        let Some(v) = values.get(fname) else {
            continue;
        };
        if v.is_null() {
            continue;
        }
        // 与 bitcask `hashmap_to_row` 的 F64 列字符串值矫正一致：F64 列的字符串值
        // → CompactValue::F64（V3 布局与 schema 配对）。其余列（I64/Bool）的
        // 字符串值不做矫正，保持原样（pax 侧亦如此）。
        let cv = if matches!(ft, FieldType::F64) {
            if let Value::String(s) = v {
                if let Ok(f) = s.parse::<f64>() {
                    CompactValue::F64(f)
                } else {
                    CompactValue::from_json_value(v.clone())
                }
            } else {
                CompactValue::from_json_value(v.clone())
            }
        } else {
            CompactValue::from_json_value(v.clone())
        };
        let ok = match &cv {
            CompactValue::Null => true,
            CompactValue::I64(_) => matches!(ft, FieldType::I64),
            CompactValue::F64(_) => matches!(ft, FieldType::F64),
            CompactValue::Bool(_) => matches!(ft, FieldType::Bool),
            CompactValue::SmallStr(_) | CompactValue::String(_) => {
                !matches!(ft, FieldType::I64 | FieldType::F64 | FieldType::Bool)
            }
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

impl PaxBackend {
    pub(crate) fn insert__shell(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
    ) -> PksResult<()> {
        self.insert_with_txn(table, key, values, None)
    }

    pub(crate) fn insert_with_txn__shell(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let old_row = self.get(table, key)?.map(|r| (*r).clone());
        let key_existed = old_row.is_some();
        self.save_txn_snapshot(txn_id, table, key, old_row)?;
        self.wal_append(table, key, wal_codec::PaxWalOp::Insert(values.clone()))
            .map_err(|e| PksError::DatabaseError(format!("WAL write failed: {}", e)))?;
        // 冷区下刷「主键升序」开关（默认开，见 `PaxBackend::set_sort_cold_flush_by_pk`）：
        // 打开时类型正确的写 upsert 到 bitcask 热区、**不直写 pax**，由 `rotate_hot_to_cold`
        // （全局排序后切块）重建「块间不重叠」的全局有序 pax 块——这是 zone_map 跨块
        // 剪枝 + 块内二分的唯一来源。仅块内排序（每 1024 行窗口各自排）无法改善跨块
        // 剪枝（块区间互相重叠），故不能靠「insert_row 时排 buffer」实现全局有序。
        // 旧 pax 同键行在 rotate 去重阶段让位（软删），LWW 不破。
        //
        // 类型不配对的写（如 String 写进 I64 列）**不能**经 bitcask V3 往返：V3 按
        // schema 类型直读裸字节，而运行时值是变长（len+bytes），错位/静默丢值。这类
        // 「降级」行与 executor `persist_insert_batch` 的降级契约同源——其文档约定
        // "pax buffer JSON 对类型不匹配原样保留（dual_channel 契约）"。故此处令其回落到
        // 下方 pax `insert_row` 原样保留路径（与 OFF 分支同源），rotate 仍会从 pax+bitcask
        // 并集重建全局有序块，正确性不受影响。
        let sort_on = self
            .tables
            .get(table)
            .map(|a| a.lock().sort_flush_by_pk)
            .unwrap_or(false);
        // 是否把本行送 bitcask V3：sort 开 且 值类型与 schema 布局配对（可安全往返）。
        let route_bitcask = sort_on
            && self
                .tables
                .get(table)
                .map(|a| {
                    let t = a.lock();
                    values_v3_layout_compatible(&t.field_names, &t.field_types, &values)
                })
                .unwrap_or(false);
        if route_bitcask {
            // 排序开关打开 + 类型正确：upsert 到热区，跳过 pax 直写；rotate 重建有序 pax。
            // 含"新行"与"已存在行更新"两种情形——都走热区 upsert，rotate 时
            // 全局排序后切块；旧 pax 同键行在去重阶段软删让位。
            pks_common::storage_backend::StorageBackend::insert_with_txn(
                &self.bitcask,
                table,
                key,
                values.clone(),
                txn_id,
            )?;
            // AI 原生系统列耐久（见 `PaxTable::sync_system_values`）：sort 开关打开时写只
            // 落 bitcask，绕过 `insert_row`（唯一抽系统列进 `t.system_values` 的写通道），
            // 否则 `save()` 落盘时向量无法经 `.pax.sys` 旁车耐久、reopen 丢向量。仅当本
            // 行携带系统列才锁表更新，避免无向量热路径每写一把表锁。
            if values
                .keys()
                .any(|k| pks_common::value::is_vector_system_column(k))
            {
                if let Some(table_arc) = self.tables.get(table) {
                    let mut t = table_arc.lock();
                    t.sync_system_values(key, &values);
                }
            }
        } else {
        // P1-S4 修复：双通道混写一致性——JSON 通道必须回写热区。
        //
        // 读路径（`get__shell` 点查、`scan*` 的 merge_rows_by_key）都是
        // **bitcask 热区优先**：热区行覆盖 pax 冷区同键行。而本方法是唯一
        // 一个只写 pax、不碰热区的写通道（`update_with_txn__shell` /
        // `delete_with_txn__shell` 均已同步热区），于是出现
        //   `insert_binary(k, 旧值)` → `insert(k, 新值)` → `get(k)` 仍读旧值
        // 的静默陈旧读——新值只存在于冷区，被热区行永久遮住。
        //
        // 修：key 确实在热区时同步热区。**守卫理由同 update_with_txn__shell**：
        // 只有热区真的持有该 key 才同步，避免给全新 key 凭空造热区副本
        // （JSON 通道新行的归属仍是 pax 冷区，热区不因此膨胀）。
        // 语义取**列合并**（`update_with_txn`）而非整行替换：insert 的
        // values 可能是部分列，合并不会把热区已有列抹成 Null（与 pax 侧
        // `update_row` 的合并语义对齐；需要整行替换的调用方走 `replace`）。
        // 事务归属一并透传——bitcask 侧快照/rollback 与冷区快照同 txn_id。
        if pks_common::storage_backend::StorageBackend::get(&self.bitcask, table, key)?.is_some() {
            pks_common::storage_backend::StorageBackend::update_with_txn(
                &self.bitcask,
                table,
                key,
                values.clone(),
                txn_id,
            )?;
        }
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::TableNotFound(table.to_string()));
        };
        let mut t = table_arc.lock();
        // 同 key 已存在（pax 块内，get_with_promote 已处理 evicted）→ 覆盖写
        // 走 update_row 原地改，维持"每 key 至多一行"不变量。纯追加
        // insert_row 会让 scan_all（平铺无去重）把旧行排在前、读回旧值，
        // 与点查 get 的 LWW 语义分裂——RMW 调用方（迁移任务 update_task_
        // status、模板 force_save_template 等）整行重写即中招。
        // update_row 返回 false（旧行在 bitcask 热区而非 pax）时回退追加，
        // 保持混合路径的既有行为。
        if key_existed {
            if !t.update_row(key, &values) {
                t.insert_row(key, values);
            }
        } else {
            t.insert_row(key, values);
        }
        }
        // A3: 注册热区条目（ref+TTL 追踪）
        self.hot_region.register(table, key);
        Ok(())
    }

    pub(crate) fn insert_many__shell(
        &self,
        table: &str,
        rows: &[(i64, HashMap<String, Value>)],
    ) -> PksResult<()> {
        for (key, values) in rows {
            self.wal_append(table, *key, wal_codec::PaxWalOp::Insert(values.clone()))
                .map_err(|e| PksError::DatabaseError(format!("WAL write failed: {}", e)))?;
        }
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::TableNotFound(table.to_string()));
        };
        let mut t = table_arc.lock();
        for (key, values) in rows {
            t.insert_row(*key, values.clone());
        }
        Ok(())
    }

    pub(crate) fn insert_binary__shell(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> PksResult<()> {
        // nopk 高水位保险（见 next_nopk_keys）：任何直写本表的 key 自动推高
        // 水位，防绕过分配接口的写入（如 WAL replay、复制流）压低水位撞键
        self.touch_nopk_hwm(table, key as u64);
        pks_common::storage_backend::StorageBackend::insert_binary(
            &self.bitcask,
            table,
            key,
            values,
        )?;
        // 铁律 9 修复：insert_binary 也必须写 WAL，否则 save checkpoint 后崩溃的新写入
        // 无法通过 WAL replay 恢复。与 insert() (L172) 保持一致。
        let value_map =
            super::backend_helpers::compact_values_to_map(table, values, &self.entity_graph_arc());
        self.wal_append(table, key, wal_codec::PaxWalOp::Insert(value_map))
            .map_err(|e| PksError::DatabaseError(format!("WAL write failed: {}", e)))?;
        // A3: 注册热区条目
        self.hot_region.register(table, key);
        // 投机列拼装喂入：与热区同轨
        self.feed_speculative_columns(table, key, values)?;
        Ok(())
    }

    pub(crate) fn next_nopk_keys__shell(
        &self,
        table: &str,
        n: u64,
    ) -> PksResult<std::ops::Range<u64>> {
        use std::sync::atomic::Ordering;
        // 首次分配：scan 对齐 + entry 建档（or_insert 与并发线程共享同一条目）
        if !self.nopk_hwm.contains_key(table) {
            let scan_max = <Self as StorageBackend>::scan(self, table)?
                .iter()
                .map(|r| r.key)
                .max()
                .unwrap_or(0) as u64;
            self.nopk_hwm
                .entry(table.to_string())
                .or_insert_with(|| std::sync::atomic::AtomicU64::new(scan_max));
        }
        // 分配：O(1) fetch_add（热路径；entry 持有期间条目不被移除——
        // nopk_hwm 无删除路径，drop_table 亦不清理，见其文档）
        let entry = self.nopk_hwm.get(table).expect("entry just ensured above");
        let base = entry.fetch_add(n, Ordering::SeqCst);
        Ok(base..base + n)
    }

    pub(crate) fn insert_binary_with_txn__shell(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        // 事务归属下沉 bitcask 热区（快照/rollback 由其 transactions 表管理），
        // PAX 冷区 WAL 语义与 autocommit 一致（rollback 的冷区恢复走 bitcask 快照）
        pks_common::storage_backend::StorageBackend::insert_binary_with_txn(
            &self.bitcask,
            table,
            key,
            values,
            txn_id,
        )?;
        let value_map =
            super::backend_helpers::compact_values_to_map(table, values, &self.entity_graph_arc());
        self.wal_append(table, key, wal_codec::PaxWalOp::Insert(value_map))
            .map_err(|e| PksError::DatabaseError(format!("WAL write failed: {}", e)))?;
        self.hot_region.register(table, key);
        Ok(())
    }

    pub(crate) fn replace_binary__shell(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> PksResult<()> {
        pks_common::storage_backend::StorageBackend::replace_binary(
            &self.bitcask,
            table,
            key,
            values,
        )?;
        // J4: 与 insert_binary 一致——replace 也必须写 WAL，否则 checkpoint 后崩溃
        // 会导致已替换行无法通过 WAL replay 恢复（旧值被 bitcask 覆盖，但 WAL 无记录）。
        let value_map =
            super::backend_helpers::compact_values_to_map(table, values, &self.entity_graph_arc());
        self.wal_append(table, key, wal_codec::PaxWalOp::Insert(value_map))
            .map_err(|e| PksError::DatabaseError(format!("WAL write failed: {}", e)))?;
        // A3: 注册热区条目（ref+TTL 追踪）
        self.hot_region.register(table, key);
        // 投机列拼装喂入：与热区同轨
        self.feed_speculative_columns(table, key, values)?;
        Ok(())
    }

    pub(crate) fn insert_many_binary__shell(
        &self,
        table: &str,
        rows: &[(i64, &[CompactValue])],
    ) -> PksResult<()> {
        const BULK_THRESHOLD: usize = 8192;
        /// 热区水位上限：超过即强制旋转到列存（防持续写入热表的热区无界增长，
        /// 见 insert_many_binary 尾部注释与 issue 台账）
        const HOT_REGION_MAX_ROWS: u64 = 8192;
        // 事务安全：有活跃事务时降级走 bitcask（直接列写不记快照，无法回滚）
        let has_active_txn = !self.transactions.read().is_empty();
        if !has_active_txn && rows.len() >= BULK_THRESHOLD && self.bulk_insert_columnar(table, rows)
        {
            return Ok(());
        }
        pks_common::storage_backend::StorageBackend::insert_many_binary(
            &self.bitcask,
            table,
            rows,
        )?;
        // 🔴 热区水位上限（docs/issues/pax-block-tombstone-no-reclaim.md 第二泄漏面）：
        // 持续写入使表级 EWMA 恒 ≥500（is_hot 常真）→ TTL 扫描的常态 rotate 永不
        // 触发 → bitcask 热区无界增长（实测小批量 churn 1.6MB/轮线性）。水位超限
        // 即强制旋转（force 路径，绕 is_hot 守卫——与 save() 强制落盘同一语义）。
        // 阈值对齐 BULK_THRESHOLD：热区滞留量与一次大批量直写的量级相当。
        if self.bitcask_hot_rows(table)? >= HOT_REGION_MAX_ROWS {
            self.rotate_hot_to_cold_force(table)?;
        }
        Ok(())
    }

    pub(crate) fn update_with_txn__shell(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, serde_json::Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let old_row = self.get(table, key)?.map(|r| (*r).clone());
        let had_old_row = old_row.is_some();
        // PKS_UPDATE_PROBE=1 三态取证（wire_compare v11.6 定位单列残行）：
        // 打 UPDATE 全链各层读态与 update_row 命中态
        let probe = std::env::var("PKS_UPDATE_PROBE").is_ok();
        let hot_pre = pks_common::storage_backend::StorageBackend::get(&self.bitcask, table, key)?;
        let pax_pre = probe.then(|| self.tables.get(table)).flatten().and_then(|a| {
            let t = a.lock();
            t.get(key).map(|r| {
                r.iter()
                    .map(|(k, v)| format!("{k}={v:?}"))
                    .collect::<Vec<_>>()
                    .join(",")
            })
        });
        if probe {
            eprintln!(
                "UPDATE-PROBE table={table} key={key} cols={:?} hot_pre={} pax_pre={:?} old_row={}",
                values.keys().collect::<Vec<_>>(),
                hot_pre.is_some(),
                pax_pre,
                had_old_row
            );
        }
        self.save_txn_snapshot(txn_id, table, key, old_row)?;
        self.wal_append(table, key, wal_codec::PaxWalOp::Update(values.clone()))
            .map_err(|e| PksError::DatabaseError(format!("WAL write failed: {}", e)))?;
        if probe {
            eprintln!("UPDATE-PROBE2 table={table} key={key} phase=pre-hot-branch hot={}", hot_pre.is_some());
        }
        // 热区同步更新（P2x，同 update_binary 的守卫理由：missing key 造新行）
        if hot_pre.is_some() {
            pks_common::storage_backend::StorageBackend::update_with_txn(
                &self.bitcask,
                table,
                key,
                values.clone(),
                txn_id,
            )?;
            if probe {
                let hot_after =
                    pks_common::storage_backend::StorageBackend::get(&self.bitcask, table, key)?;
                eprintln!(
                    "UPDATE-PROBE2 table={table} key={key} phase=after-bitcask-update hot_row={:?}",
                    hot_after.map(|r| {
                        r.iter()
                            .map(|(k, v)| format!("{k}={}", if matches!(v, pks_common::value::CompactValue::Null) { "N".into() } else { format!("{v:?}") }))
                            .collect::<Vec<_>>()
                            .join(",")
                    })
                );
            }
        }
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::TableNotFound(table.to_string()));
        };
        // wire_compare v11.5 修复（PK 读永久失效根因链）：
        // ① update_row 返回值此前被丢弃——key_index miss（rotate 与并发
        //    UPDATE 竞态窗口）= 静默丢更新。现在显式检查。
        let updated = table_arc.lock().update_row(key, &values);
        if probe {
            let pax_post = self.get(table, key)?.map(|r| {
                r.iter()
                    .map(|(k, v)| format!("{k}={v:?}"))
                    .collect::<Vec<_>>()
                    .join(",")
            });
            let hot_post =
                pks_common::storage_backend::StorageBackend::get(&self.bitcask, table, key)?;
            let hot_row = hot_post.as_ref().map(|r| {
                r.iter()
                    .map(|(k, v)| format!("{k}={v:?}"))
                    .collect::<Vec<_>>()
                    .join(",")
            });
            eprintln!(
                "UPDATE-PROBE updated={updated} pax_post={pax_post:?} hot_post={hot_row:?}"
            );
        }
        if !updated && had_old_row && hot_pre.is_none() {
            // v11.8 假阳性修正（2026-10-09，BATCH-53 移交轮）：原判据
            // `!updated && had_old_row` 在**纯热区形态**（行只在 bitcask、
            // pax buffer/key_index 均无——open_memory 库全量如此）下必误报：
            // had_old_row 来自合并读（bitcask 优先），update_row 只查 pax 层，
            // 两层视野差被误判为 rotate 竞态。真竞态判据收紧为「pax miss
            // **且** 热区分支未执行」：行不在热区（hot_pre=None）而 pax 又
            // miss、合并读却可见过 = 行确实在 rotate 窗口里消失，才是
            // v11.5 要拦的静默丢更新。纯热区行由上方 update_with_txn 已
            // 正确更新，②的 pax→热区回填随后兜底——放行。
            return Err(PksError::Internal(format!(
                "pax update_row missed key {key} that was readable moments ago (rotate race window); refusing silent loss"
            )));
        }
        // ② pax 更新成功而 bitcask 无行（行已 rotate 到冷区）时，此前两层
        //    分裂：get 是 bitcask 优先，若热区残留旧/半清理行会永久遮蔽
        //    pax 新值（线上实锤：UPDATE 1 后 PK 读恒空、scan 可见）。修复：
        //    以 pax 合并后的完整行回填热区，保证读优先层永远反映最新值。
        //
        //    v11.7 修复（探针实锤的 6 列残行根因）：回填 map 必须剔除
        //    `_pks_uid`/`_pks_owner` **泄漏列**——它们是 pax 侧 system_values
        //    sidecar 的产物（get 挂载），若 bitcask schema 未含此列，带它写
        //    bitcask → hashmap_to_row 对未知列走 Row::set 追加 → N 列 Row 经
        //    M 列 field_types 序列化 → 列位错乱 →「aid/bid/filler 全 Null、
        //    仅 SET 列有值」的单列残行。
        //    v11.8 收紧（同 bitcask 三处 is_meta_leak_column 判定）：只剥
        //    **schema 外**泄漏列；bitcask schema 声明过的 `_pks_uid`（uid
        //    回填落点）正常带值回填——v11.7 无差别剥除使 uid 值在 rotate
        //    回填链上丢失。
        if !updated || pks_common::storage_backend::StorageBackend::get(&self.bitcask, table, key)?.is_none() {
            if let Some(row) = self.get(table, key)? {
                // bitcask schema = 同一 entity_graph（PksDb 注入双方），据此
                // 判定 `_pks_*` 是否 schema 内声明列（uid 回填落点）。
                let bitcask_schema: Vec<String> = self
                    .entity_graph_arc()
                    .get(table)
                    .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
                    .unwrap_or_default();
                let m: HashMap<String, serde_json::Value> = row
                    .iter()
                    .filter(|(k, _)| {
                        !(k.starts_with("_pks_") && !bitcask_schema.iter().any(|n| n == k))
                            && !pks_common::value::is_vector_system_column(k)
                    })
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect();
                pks_common::storage_backend::StorageBackend::insert_with_txn(
                    &self.bitcask,
                    table,
                    key,
                    m,
                    txn_id,
                )?;
            }
        }
        // 投机列失效：update 是部分列更新，预拼块作废该 key
        self.speculative_columns.invalidate(table, key);
        Ok(())
    }

    pub(crate) fn update_atomic__shell(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        self.update_atomic_with_txn(table, key, atomic_data, None)
    }

    pub(crate) fn update_atomic_with_txn__shell(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let old_row = self.get(table, key)?.map(|r| (*r).clone());
        self.save_txn_snapshot(txn_id, table, key, old_row)?;
        // 修复：原子列更新原代码没写 WAL，崩溃恢复丢失更新
        self.wal_append(table, key, wal_codec::PaxWalOp::Update(atomic_data.clone()))
            .map_err(|e| PksError::DatabaseError(format!("WAL write failed: {}", e)))?;
        // 热区同步原子更新（P2x，同 update_binary 的守卫理由：missing key 造新行）
        if pks_common::storage_backend::StorageBackend::get(&self.bitcask, table, key)?.is_some() {
            pks_common::storage_backend::StorageBackend::update_atomic_with_txn(
                &self.bitcask,
                table,
                key,
                atomic_data,
                txn_id,
            )?;
        }
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::TableNotFound(table.to_string()));
        };
        let mut t = table_arc.lock();
        t.flush_buffer();
        apply_atomic_column_update(&mut t, key, atomic_data)?;
        Ok(())
    }

    pub(crate) fn delete_with_txn__shell(
        &self,
        table: &str,
        key: i64,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let old_row = self.get(table, key)?.map(|r| (*r).clone());
        self.save_txn_snapshot(txn_id, table, key, old_row)?;
        self.wal_append(table, key, wal_codec::PaxWalOp::Delete)
            .map_err(|e| PksError::DatabaseError(format!("WAL write failed: {}", e)))?;
        // 从 bitcask 热区删除（insert_many_binary 小批量走 bitcask，删除须同步）
        pks_common::storage_backend::StorageBackend::delete_with_txn(
            &self.bitcask,
            table,
            key,
            txn_id,
        )?;
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::TableNotFound(table.to_string()));
        };
        table_arc.lock().delete_row(key);
        // 投机列失效：已删行的预拼块作废
        self.speculative_columns.invalidate(table, key);
        Ok(())
    }
}
