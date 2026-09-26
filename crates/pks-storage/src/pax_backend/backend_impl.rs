//! StorageBackend trait 实现
//!
//! 将 PaxBackend 的 StorageBackend trait 实现从 mod.rs 拆分出来，
//! 以满足单文件不超过 300 行的架构约束。
//! 辅助函数和部分方法体已拆至 backend_helpers.rs。

use super::backend_helpers::{apply_atomic_column_update, compact_values_to_map};
use super::*;
use pks_common::entity::EntityDef;
use pks_common::error::PksError;
use pks_common::value::{CompactValue, Row};
use pks_common::storage_backend::{StorageBackend};
use pks_common::backend_utils::{Transaction};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

impl StorageBackend for PaxBackend {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn open(&self, path: &Path) -> PksResult<()> {
        if path.exists() {
            // P4.R1 修复：从 schemas 目录加载 entity 定义
            let schemas_dir = path.join("schemas");
            if schemas_dir.exists()
                && let Ok(entries) = std::fs::read_dir(&schemas_dir)
            {
                let eg = self.entity_graph_arc();
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("json")
                        && let Some(table_name) = p.file_stem().and_then(|s| s.to_str())
                        && let Ok(json) = std::fs::read_to_string(&p)
                        && let Ok(entity) = serde_json::from_str::<pks_common::entity::EntityDef>(&json)
                    {
                        eg.insert(table_name.to_string(), entity);
                    }
                }
            }

            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("pax")
                        && let Some(table_name) = p.file_stem().and_then(|s| s.to_str())
                    {
                        // P4.R1：从实例级 entity_graph 读取 schema，避免全局 static 污染多实例
                        if let Some(entity) = self.entity_graph_arc().get(table_name)
                            && let Ok(table) = utils::load_table_from_file(&p, &entity)
                        {
                            self.tables.insert(
                                table_name.to_string(),
                                Arc::new(parking_lot::Mutex::new(table)),
                            );
                        }
                    }
                }
            }
        }

        let tables_ref = &self.tables;
        // P4.R1：闭包外捕获 entity_graph Arc，避免闭包内借用 self 冲突
        let entity_graph = self.entity_graph_arc();
        self.wal_replay(|table, key, op| {
            // 崩溃恢复：表未持久化到 .pax 但 entity 已注册时，从 schema 自动建空表
            if !tables_ref.contains_key(table)
                && let Some(entity) = entity_graph.get(table)
            {
                tables_ref.insert(table.to_string(), Arc::new(self.create_pax_table(&entity)));
            }
            if let Some(table_arc) = tables_ref.get(table) {
                let mut t = table_arc.lock();
                match op {
                    wal_codec::PaxWalOp::Insert(values) => {
                        t.insert_row(key, values.clone());
                    }
                    wal_codec::PaxWalOp::Update(updates) => {
                        t.update_row(key, updates);
                    }
                    wal_codec::PaxWalOp::Delete => {
                        t.delete_row(key);
                    }
                }
            }
            Ok(())
        })
        .map_err(|e| PksError::DatabaseError(format!("WAL replay failed: {}", e)))?;

        self.sync_entity_graph();
        Ok(())
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        // 硬化：表名路径遍历校验（defense-in-depth，与 validate_request 互补）。
        // 系统变体：放行 SYSTEM_TABLES 白名单精确表名（内部 ensure 路径建
        // `__audit_log`/`__pks_identity_links` 等；用户仿冒 `__fake` 仍拒）。
        // Plan34 S3-b：DSQP 校验已 crate 化（pks-protocol），storage 直引跨 crate 路径
        pks_protocol::validate::validate_table_name_system(&entity.table_name)?;

        // 同步在 bitcask 热区创建 namespace（insert/get/scan 需要）
        pks_common::storage_backend::StorageBackend::create_table(&self.bitcask, entity)?;

        self.tables.insert(
            entity.table_name.clone(),
            Arc::new(self.create_pax_table(entity)),
        );
        // B48（BATCH-47 🔴-3）：表纪元递增——同表名的 DROP/重建循环由此推进
        // 纪元，rotate 关键段首尾校验不一致即丢弃旋转产物（防旧行进新表）
        {
            let mut e = self.table_epochs.entry(entity.table_name.clone()).or_insert(0);
            *e += 1;
        }
        // 注册到 entity_graph（PAX backend 层也需要维护 entity 注册表）
        // F7: 改用写锁，与 bitcask 后端一致，消除并发 create_table 的 TOCTOU 覆盖。
        let eg = self.entity_graph.write();
        eg.insert(entity.table_name.clone(), entity.clone());
        // P4.R1 修复：同步持久化 entity 定义到 data_dir/schemas/（支持 WAL replay 无需 save）
        if !self.data_dir.as_os_str().is_empty() {
            let schemas_dir = self.data_dir.join("schemas");
            if let Err(e) = std::fs::create_dir_all(&schemas_dir) {
                // 忽略创建失败（可能权限问题或 data_dir 为空）
                let _ = e;
            } else {
                let schema_path = schemas_dir.join(format!("{}.json", entity.table_name));
                let json = serde_json::to_string_pretty(entity).map_err(PksError::Json)?;
                // B50: 写失败必须返回错误（铁律 7），否则 WAL replay 找不到 schema 导致数据错乱
                std::fs::write(&schema_path, json).map_err(PksError::Io)?;
            }
        }
        Ok(())
    }

    fn drop_table(&self, table: &str) -> PksResult<()> {
        // 硬化：表名路径遍历校验（defense-in-depth）
        pks_protocol::validate::validate_table_name(table)?;
        // B48：纪元递增先于一切清理——此后任何持有旧纪元的在途 rotate 都会
        // 在注册前被首尾校验拦截（旧行进新表的幽灵行竞态，BATCH-47 🔴-3）
        {
            let mut e = self.table_epochs.entry(table.to_string()).or_insert(0);
            *e += 1;
        }
        // 同步清理 bitcask 热区 namespace
        let _ = pks_common::storage_backend::StorageBackend::drop_table(&self.bitcask, table);
        // B48 双保险：DROP 后复核热区真清零——残留行会在重建表的下一轮
        // rotate 被注册进新表（幽灵行，BATCH-48 §8.2 数字级实锤：rotate 旋出
        // 9466 keys 其中 8031 为 DROP 前残留）。live_keys 快照与物理 journal
        // 之间存在漏网（reader 保护跳过的 key 由 DROP 兜底，仍有漂移观测），
        // 故以 scan 复核为准，非零即按扫描结果补 tombstone 一轮。
        {
            let leftover = self.scan_raw_fmt_bitcask(table).unwrap_or_default();
            if std::env::var("B48_PROBE").is_ok() {
                eprintln!("B48-PROBE drop-recheck table={table} leftover={}", leftover.len());
            }
            if !leftover.is_empty() {
                tracing::warn!(
                    table = %table,
                    leftover = leftover.len(),
                    "drop_table: bitcask 复核发现残留，补清"
                );
                for (k, _, _) in &leftover {
                    let _ = pks_common::storage_backend::StorageBackend::delete(
                        &self.bitcask,
                        table,
                        *k,
                    );
                }
                let recheck = self.scan_raw_fmt_bitcask(table).unwrap_or_default();
                if !recheck.is_empty() {
                    tracing::error!(
                        table = %table,
                        recheck = recheck.len(),
                        "drop_table: 补清后仍有残留（journal append 持续失败？）——需人工介入"
                    );
                }
            }
        }
        // 清理 entity_graph 注册
        self.entity_graph.read().remove(table);
        // 删除内存表
        self.tables.remove(table);
        // 删除物理文件（.pax 数据 + schemas/{table}.json 定义）
        // CR-2026-09-06-#6：物理删除失败不再静默吞。原实现 `let _ =` ——文件
        // 删除失败（权限/被占用）后重启，save/load 路径会按磁盘文件重建表，
        // "已 drop 的表复活"且含旧数据。删除失败 → 显式报错（用户可见）+
        // warn 留痕；NotFound 是幂等成功语义（文件本就不存在 = 目标已达成）。
        if !self.data_dir.as_os_str().is_empty() {
            let pax_path = self.data_dir.join(format!("{}.pax", table));
            if let Err(e) = std::fs::remove_file(&pax_path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(path = %pax_path.display(), error = %e, "drop_table: .pax 删除失败（表可能复活，请人工清理）");
                return Err(PksError::Io(e));
            }
            let schema_path = self
                .data_dir
                .join("schemas")
                .join(format!("{}.json", table));
            if let Err(e) = std::fs::remove_file(&schema_path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(path = %schema_path.display(), error = %e, "drop_table: schema json 删除失败（表定义可能复活，请人工清理）");
                return Err(PksError::Io(e));
            }
        }
        Ok(())
    }

    /// 表改名（Plan52 RENAME TABLE）：物理文件 rename + 内存键迁移 +
    /// bitcask namespace 改名（元数据操作，零数据迁移）。
    fn rename_table(&self, old: &str, new: &str) -> PksResult<()> {
        pks_protocol::validate::validate_table_name(old)?;
        pks_protocol::validate::validate_table_name(new)?;

        // 顺序：先物理文件，后内存。物理 rename 失败时内存未动，可重试；
        // 内存迁移不会失败（DashMap remove/insert），无半改名窗口。
        if !self.data_dir.as_os_str().is_empty() {
            let old_pax = self.data_dir.join(format!("{}.pax", old));
            let new_pax = self.data_dir.join(format!("{}.pax", new));
            if old_pax.exists() {
                std::fs::rename(&old_pax, &new_pax).map_err(PksError::Io)?;
            }
            let old_json = self.data_dir.join("schemas").join(format!("{}.json", old));
            let new_json = self.data_dir.join("schemas").join(format!("{}.json", new));
            if old_json.exists() {
                std::fs::rename(&old_json, &new_json).map_err(PksError::Io)?;
            }
        }

        // bitcask namespace 改名（engine 层追加新 frame + 映射切换）
        pks_common::storage_backend::StorageBackend::rename_table(&self.bitcask, old, new)?;

        // 内存键迁移：tables + PaxTable 内部 table_name + entity_graph
        if let Some((_, table_arc)) = self.tables.remove(old) {
            table_arc.lock().table_name = new.to_string();
            self.tables.insert(new.to_string(), table_arc);
        }
        {
            let eg = self.entity_graph.write();
            if let Some((_, mut entity)) = eg.remove(old) {
                entity.table_name = new.to_string();
                eg.insert(new.to_string(), entity);
            }
        }
        Ok(())
    }

    /// 列重命名（Plan52 RENAME COLUMN）：表级 Mutex 内改 PaxTable 元数据。
    fn alter_rename_column(&self, table: &str, old: &str, new: &str) -> PksResult<()> {
        let table_arc = self
            .tables
            .get(table)
            .map(|t| t.clone())
            .ok_or_else(|| PksError::TableNotFound(table.to_string()))?;
        let mut pax = table_arc.lock();
        pax.rename_column(old, new)?;

        // bitcask 热区 schema 同步
        self.bitcask.update_ns_schema(table)?;
        Ok(())
    }

    /// 尾追加列（Plan52 ADD COLUMN）：表级 Mutex 内改 PaxTable 元数据。
    fn alter_add_column(
        &self,
        table: &str,
        field: &pks_common::entity::FieldDef,
    ) -> PksResult<()> {
        let table_arc = self
            .tables
            .get(table)
            .map(|t| t.clone())
            .ok_or_else(|| PksError::TableNotFound(table.to_string()))?;
        let mut pax = table_arc.lock();
        pax.add_column(field)?;

        // bitcask 热区 schema 同步
        self.bitcask.update_ns_schema(table)?;
        Ok(())
    }

    /// P4.R1：接收 PksDb 创建的 entity_graph Arc，替换自身空 DashMap。
    ///
    /// 使 storage 层的 schema 查询（compact_values_to_map / WAL 重放建表）
    /// 能看到 create_table 写入的实体定义，修复 entity_graph 不同步问题。
    fn inject_entity_graph(&self, entity_graph: Arc<dashmap::DashMap<String, EntityDef>>) {
        *self.entity_graph.write() = entity_graph;
    }

    /// 归属章/RLS 判定：查实例级 entity_graph（注入后与 PksDb 同一份）。
    fn table_has_field(&self, table: &str, field: &str) -> bool {
        self.entity_graph_arc()
            .get(table)
            .is_some_and(|e| e.fields.iter().any(|f| f.name == field))
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.insert_with_txn(table, key, values, None)
    }

    fn insert_with_txn(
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
        // A3: 注册热区条目（ref+TTL 追踪）
        self.hot_region.register(table, key);
        Ok(())
    }

    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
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

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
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

    /// 无主键表 key 批量分配（PaxBackend 覆盖版）：per-table 单调高水位。
    ///
    /// 表首次分配时 scan 对齐既有 max(key)（此后不再扫）；分配 O(1)
    /// fetch_add。与 trait 默认实现（每批全表 scan）的差异见 trait 文档。
    fn next_nopk_keys(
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
        let entry = self
            .nopk_hwm
            .get(table)
            .expect("entry just ensured above");
        let base = entry.fetch_add(n, Ordering::SeqCst);
        Ok(base..base + n)
    }

    fn insert_binary_with_txn(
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

    fn replace_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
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

    /// 批量二进制写入——P0 阈值分流：
    /// - 大批量 (≥8192 行) 且无活跃事务：直接构建列存 PaxBlock 并 register，跳过 bitcask 全链路
    /// - 小批量或有活跃事务：走 bitcask 行存热区（低延迟点查友好 + 事务安全）
    fn insert_many_binary(&self, table: &str, rows: &[(i64, &[CompactValue])]) -> PksResult<()> {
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
        pks_common::storage_backend::StorageBackend::insert_many_binary(&self.bitcask, table, rows)?;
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

    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        // 先查 bitcask 热区
        if let Some(v) =
            pks_common::storage_backend::StorageBackend::get_raw(&self.bitcask, table, key)?
        {
            // ref+TTL: touch 学习率（EWMA 频率更新 + TTL 刷新）
            self.hot_region.touch(table, key);
            self.touch_heat(table);
            return Ok(Some(v));
        }

        // miss 查 pax 列存（点查路径：evicted 块先 force 回提，同 get）
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::TableNotFound(table.to_string()));
        };
        let mut t = table_arc.lock();
        if let Some(row) = t.get_with_promote(key) {
            // A6: 冷→热自动提升——读到的冷区数据注册到热区
            self.hot_region.register(table, key);
            let mut buf = Vec::with_capacity(row.values.len() * 16);
            for val in row.values.iter() {
                pks_common::binary_codec::encode_value_to_bytes(val, &mut buf);
            }
            return Ok(Some(Arc::new(buf)));
        }
        Ok(None)
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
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

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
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

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.update_with_txn(table, key, values, None)
    }

    fn update_with_txn(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, serde_json::Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let old_row = self.get(table, key)?.map(|r| (*r).clone());
        self.save_txn_snapshot(txn_id, table, key, old_row)?;
        self.wal_append(table, key, wal_codec::PaxWalOp::Update(values.clone()))
            .map_err(|e| PksError::DatabaseError(format!("WAL write failed: {}", e)))?;
        // 热区同步更新（P2x，同 update_binary 的守卫理由：missing key 造新行）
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
        table_arc.lock().update_row(key, &values);
        // 投机列失效：update 是部分列更新，预拼块作废该 key
        self.speculative_columns.invalidate(table, key);
        Ok(())
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        self.update_atomic_with_txn(table, key, atomic_data, None)
    }

    fn update_atomic_with_txn(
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

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        self.delete_with_txn(table, key, None)
    }

    fn delete_with_txn(&self, table: &str, key: i64, txn_id: Option<&str>) -> PksResult<()> {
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

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let mut rows = self.do_scan(table)?;
        let hot_rows = self.scan_bitcask(table)?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        Self::merge_rows_by_key(&mut rows, hot_rows);
        Ok(rows)
    }

    /// P0 列直出：pax 列块直接输出 ColumnarChunk（零行组装），bitcask 热区行
    /// （少量）转列追加为尾块。去重语义与 scan() 一致：热区同 key 覆盖 pax。
    fn scan_columns(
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
        let pax_chunks = {
            let Some(table_arc) = self.tables.get(table) else {
                return Err(PksError::TableNotFound(table.to_string()));
            };
            let t = table_arc.lock();
            t.scan_columns(fields, &hot_keys)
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
        Ok(chunks)
    }

    /// plan30：带块级剪枝提示的列直出。pax 块按 zone map × hint 交空跳块（
    /// `PaxTable::scan_columns_pruned`），热区尾块无 zone map 恒全量——正确性
    /// 由 DataFusion FilterExec 兜底，hints 仅减少 gather 数据量。
    fn scan_columns_pruned(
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
        let pax_chunks = {
            let Some(table_arc) = self.tables.get(table) else {
                return Err(PksError::TableNotFound(table.to_string()));
            };
            let t = table_arc.lock();
            t.scan_columns_pruned(fields, &hot_keys, hints)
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
        Ok(chunks)
    }

    /// plan32 W2.5：仅键扫描——空投影（count(*) 等无列聚合）不需要任何数据列。
    /// pax 侧零列接触（`PaxTable::scan_keys_pruned`：存活键 + zone map 剪枝）；
    /// 热区行存本就少量，仍走行路径取键（覆盖语义：热区 key 先剔除 pax 旧行）。
    fn scan_keys_pruned(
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

    /// plan36 S2：流式列扫描。lazy 表按需解压磁盘块逐块产出（chunk 即弃，
    /// 内存界 = 在飞块）；eager 表走默认实现（Vec 打包）。
    ///
    /// 惰性块刚解压：无删除标记、pending 空、无热区覆盖——delta/stable 合并
    /// 语义退化为「stable 键集 ∖ delta 键集」判定（键集从 idx 区间推，不触块）。
    /// plan37：本方法由 [`LazyChunkStream`](crate::pax_backend::pax_lazy_stream::LazyChunkStream)
    /// 支撑（适配器串行消费），无锁并行消费走 [`Self::lazy_chunk_stream`]。
    fn scan_columns_iter(
        &self,
        table: &str,
        fields: &[String],
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
    ) -> PksResult<(
        Box<dyn Iterator<Item = PksResult<pks_common::storage_backend::ColumnarChunk>> + Send>,
        usize,
    )> {
        match self.build_lazy_stream(table, fields, hints, false)? {
            Some((stream, partitions)) => Ok((
                Box::new(crate::pax_backend::pax_lazy_stream::LazyChunkIter(stream)),
                partitions,
            )),
            None => <Self as pks_common::storage_backend::StorageBackend>::scan_columns_iter(
                self, table, fields, hints,
            ),
        }
    }

    /// plan36 S2：lazy 表标记（provider 据此走流式 plan）。
    fn has_lazy_scan(&self, table: &str) -> bool {
        self.lazy_sources.contains_key(table)
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        let mut rows = self.do_scan_projected(table, fields)?;
        let hot_rows = self.scan_projected_bitcask(table, fields)?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        Self::merge_rows_by_key(&mut rows, hot_rows);
        Ok(rows)
    }

    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        let mut rows = self.do_scan_filtered(table, filters)?;
        let hot_rows = self.scan_filtered_bitcask(table, filters)?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        Self::merge_rows_by_key(&mut rows, hot_rows);
        Ok(rows)
    }

    fn scan_filtered_projected(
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

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        let mut rows = self.do_scan_raw(table)?;
        let hot_rows = self.scan_raw_bitcask(table)?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        Self::merge_raw_by_key(&mut rows, hot_rows);
        Ok(rows)
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let mut rows = self.do_scan_range(table, start, end)?;
        let hot_rows = self.scan_range_bitcask(table, start, end)?;
        if !hot_rows.is_empty() {
            self.touch_heat(table);
        }
        Self::merge_rows_by_key(&mut rows, hot_rows);
        Ok(rows)
    }

    fn count(&self, table: &str) -> PksResult<u64> {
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
            let in_unflushed =
                |k: i64| t.buffer.iter().any(|(bk, _)| *bk == k) || t.buffer_compact.iter().any(|(bk, _)| *bk == k);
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

    fn list_tables(&self) -> PksResult<Vec<String>> {
        Ok(self.tables.iter().map(|e| e.key().clone()).collect())
    }

    fn flush(&self) -> PksResult<()> {
        for entry in self.tables.iter() {
            let mut t = entry.value().lock();
            t.flush_buffer();
            t.flush_buffer_compact();
        }
        Ok(())
    }

    fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        let begin_ts = self.timestamp_oracle.begin();
        let txn = Transaction {
            txn_id: txn_id.to_string(),
            status: pks_common::backend_utils::TransactionStatus::Active,
            snapshot: HashMap::new(),
            begin_ts,
            commit_ts: None,
        };
        self.transactions
            .write()
            .insert(txn_id.to_string(), txn.clone());
        Ok(txn)
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        // W7: 分配 commit_ts 并从活跃集合移除
        if let Some(txn) = self.transactions.write().get(txn_id) {
            self.timestamp_oracle.commit(txn.begin_ts);
        }
        self.transactions.write().remove(txn_id);
        Ok(())
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        self.do_rollback(txn_id)
    }

    /// PITR：回放本地 WAL 到 `as_of_lsn`（含），返回 `table` 在该 LSN 时刻的状态。
    ///
    /// 语义（AS OF）：遍历 WAL 中 `entry.lsn <= as_of_lsn` 的记录，按 table 过滤，
    /// 按 Insert/Update/Delete 重建内存状态。WAL 未启用或文件不存在时返回 Err。
    ///
    /// 注：此方法在 PaxBackend 自己的抽象边界内读自己的 WAL，不暴露 WAL 格式给查询层。
    fn pitr_scan_as_of(&self, table: &str, as_of_lsn: u64) -> PksResult<Vec<Row>> {
        use crate::wal::reader::WalReader;
        use crate::wal::types::WalOpType;

        if !self.wal_is_enabled() {
            return Err(PksError::Internal(
                "WAL not enabled, PITR AS OF unavailable (use PaxBackend::new_with_wal)".into(),
            ));
        }
        let wal_path = self.data_dir.join("pax.wal");
        if !wal_path.exists() {
            // WAL 已启用但文件尚未创建（空库）：回放结果为空
            return Ok(Vec::new());
        }

        let reader = WalReader::open(&wal_path)
            .map_err(|e| PksError::Internal(format!("PITR: open WAL failed: {e}")))?;

        // key → (values, 该值的 LSN)，用 HashMap 记录"LSN 序"最后一次写入的状态
        // CR-2026-09-06-D3：值附带 LSN——同 key 多次写时以 LSN 比较（而非物理
        // 文件序）决定谁胜出。WAL 物理序可能因 GroupCommitWal 的分配/发送交错
        // 出现相邻倒置，AS OF 语义的时间轴是 LSN，不是文件偏移。
        let mut state: HashMap<i64, (HashMap<String, Value>, u64)> = HashMap::new();

        for entry in reader {
            let entry = match entry {
                Ok(e) => e,
                // 尾部撕裂帧（WAL 未完整 fsync）→ 停止回放，返回已重建状态
                Err(_) => break,
            };
            // CR-2026-09-06-D1：不再假设 WAL 物理序 = LSN 单调序。
            // GroupCommitWal::write 的 LSN 分配（fetch_add）与 channel send 之间
            // 存在交错窗口：并发写下 channel 接收序可能为 [lsn=2, lsn=1]。
            // 原实现 `lsn > as_of → break` 会在 lsn=2 处提前终止，漏掉后续
            // 物理位置更靠后的 lsn=1。改为 continue（扫描全文件，逐条过滤），
            // 正确性优先——PITR 非热路径，全扫描成本可接受。
            if entry.lsn.0 > as_of_lsn {
                continue; // AS OF 语义：只回放 lsn <= as_of 的记录
            }
            if entry.table != table {
                continue;
            }
            match entry.op_type {
                WalOpType::Insert | WalOpType::Update => {
                    // PaxWalEntry::decode 还原 Insert/Update 的字段 HashMap
                    if let Ok(pax) = PaxWalEntry::decode(&entry.data) {
                        match pax.op {
                            PaxWalOp::Insert(map) | PaxWalOp::Update(map) => {
                                // D3：仅当本条 LSN 比 key 现值的 LSN 新才覆盖
                                // （物理序倒置时旧 LSN 不得覆盖新 LSN）
                                let is_newer = state
                                    .get(&entry.key)
                                    .map(|(_, old_lsn)| entry.lsn.0 > *old_lsn)
                                    .unwrap_or(true);
                                if is_newer {
                                    state.insert(entry.key, (map, entry.lsn.0));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                WalOpType::Delete => {
                    // Delete 也按 LSN 序生效：更旧的 Delete 不得删除更新的写
                    let is_newer = state
                        .get(&entry.key)
                        .map(|(_, old_lsn)| entry.lsn.0 > *old_lsn)
                        .unwrap_or(true);
                    if is_newer {
                        state.remove(&entry.key);
                    }
                }
                _ => {} // Begin/Commit/DDL/ACL 不影响表数据
            }
        }

        // 收集所有出现过的字段名（用于 Row::from_hashmap 的 field_names 参数）
        let field_set: Vec<String> = state
            .values()
            .flat_map(|(m, _)| m.keys().cloned())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();

        let rows = state
            .into_iter()
            .map(|(key, (map, _))| Row::from_hashmap(key, map, &field_set))
            .collect();
        Ok(rows)
    }

    // ─────────────────────────────────────────────────────────────────────────
    // 配置热切换/导出（delegate 内部 bitcask L0）
    //
    // F2a 回归修复：默认引擎切到 pax 后，region/flush/gc/加密/压缩参数此前
    // 落 trait 默认实现（set 丢弃、get 返回 0）——update_config 静默失效、
    // export_config 导出假值。这些参数本质是 L0 行缓冲（bitcask）的运行时
    // 参数，委托内部实例（与 get/scan 委托同一先例）。
    // ─────────────────────────────────────────────────────────────────────────

    fn set_region_size_mb(&self, mb: u64) -> PksResult<()> {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::set_region_size_mb(&self.bitcask, mb)
    }

    fn get_region_size_mb(&self) -> u64 {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::get_region_size_mb(&self.bitcask)
    }

    fn set_flush_interval_ms(&self, ms: u64) -> PksResult<()> {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::set_flush_interval_ms(&self.bitcask, ms)
    }

    fn get_flush_interval_ms(&self) -> u64 {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::get_flush_interval_ms(&self.bitcask)
    }

    fn set_gc_threshold(&self, threshold: usize) -> PksResult<()> {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::set_gc_threshold(&self.bitcask, threshold)
    }

    fn get_gc_threshold(&self) -> usize {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::get_gc_threshold(&self.bitcask)
    }

    fn set_encryption(&self, enable: bool, provider_name: &str) -> PksResult<()> {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::set_encryption(&self.bitcask, enable, provider_name)
    }

    fn get_encryption_enabled(&self) -> bool {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::get_encryption_enabled(&self.bitcask)
    }

    fn get_crypto_provider(&self) -> String {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::get_crypto_provider(&self.bitcask)
    }

    fn set_compression(&self, enable: bool) -> PksResult<()> {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::set_compression(&self.bitcask, enable)
    }

    fn get_compression_enabled(&self) -> bool {
        use pks_common::storage_backend::StorageBackend as _SB;
        _SB::get_compression_enabled(&self.bitcask)
    }
}

impl PaxBackend {
    /// bitcask 热区当前行数（O(1)：engine 侧 AtomicU64）。表不存在返回 0。
    fn bitcask_hot_rows(&self, table: &str) -> PksResult<u64> {
        pks_common::storage_backend::StorageBackend::count(&self.bitcask, table).or(Ok(0))
    }

    /// 投机列拼装喂入：insert_binary / replace_binary 写入成功后调用。
    ///
    /// schema 从 PaxTable 权威取（field_names_arc 复用 Arc，零 clone）；
    /// 表不存在 / 纯内存 WAL replay 等场景静默跳过（投机器可选，正确性零依赖）。
    /// 失败永不阻断主路径——喂入是旁路加速，出错即当未发生。
    fn feed_speculative_columns(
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
    ) -> PksResult<
        Option<(std::sync::Arc<crate::pax_backend::pax_lazy_stream::LazyChunkStream>, usize)>,
    > {
        self.build_lazy_stream(table, fields, hints, false)
    }

    /// 零投影（COUNT(*) 等）专用：fields 为空时全列跳帧不解压，keys 钉行数。
    pub fn lazy_chunk_stream_keys_only(
        &self,
        table: &str,
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
    ) -> PksResult<
        Option<(std::sync::Arc<crate::pax_backend::pax_lazy_stream::LazyChunkStream>, usize)>,
    > {
        self.build_lazy_stream(table, &[], hints, true)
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
        let Some((stream, _)) = self.build_lazy_stream(table, &names, &std::collections::HashMap::new(), false)?
        else {
            return Ok(None);
        };
        let field_names: std::sync::Arc<Vec<String>> = std::sync::Arc::new(names);
        let mut rows: Vec<pks_common::value::Row> = Vec::new();
        while let Some(chunk) = stream.next_chunk() {
            let chunk = chunk?;
            let n = chunk.num_rows();
            for i in 0..n {
                let values: smallvec::SmallVec<
                    [pks_common::value::CompactValue; 8],
                > = chunk
                    .columns
                    .iter()
                    .map(|col| col.get_compact(i))
                    .collect();
                rows.push(pks_common::value::Row {
                    key: *chunk
                        .keys
                        .get(i)
                        .ok_or_else(|| PksError::Internal("lazy chunk keys underflow".into()))?,
                    field_names: std::sync::Arc::clone(&field_names),
                    values,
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
    fn build_lazy_stream(
        &self,
        table: &str,
        fields: &[String],
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
        keys_only: bool,
    ) -> PksResult<
        Option<(std::sync::Arc<crate::pax_backend::pax_lazy_stream::LazyChunkStream>, usize)>,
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
            .get(&src.entity().primary_key().map(|f| f.name.clone()).unwrap_or_default())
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
        );
        let partitions = stream.partitions();
        Ok(Some((std::sync::Arc::new(stream), partitions)))
    }
}

#[cfg(test)]
mod lazy_stream_route_tests {
    use super::super::PaxBackend;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;
    use pks_common::value::CompactValue;

    fn backend_with_table(name: &str) -> PaxBackend {
        let b = PaxBackend::new();
        let entity = EntityDef {
            table_name: name.into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        b.entity_graph.read().insert(name.to_string(), entity.clone());
        let _ = b.create_table(&entity);
        for i in 1..=3i64 {
            let _ = b.insert_binary(name, i, &[CompactValue::I64(i)]);
        }
        b
    }

    #[test]
    fn lazy_chunk_stream_unknown_table_none_or_err() {
        let b = PaxBackend::new();
        // 未知表：无 entity → build_lazy_stream 内部报 TableNotFound 或 None
        let r = b.lazy_chunk_stream("ghost_tbl", &[], &Default::default());
        assert!(r.is_err() || r.unwrap().is_none(), "未知表不 panic");
    }

    #[test]
    fn lazy_scan_all_rows_unknown_table_err() {
        let b = PaxBackend::new();
        let r = b.lazy_scan_all_rows("ghost_tbl");
        assert!(r.is_err(), "未知表显式报错");
    }

    #[test]
    fn lazy_scan_all_rows_known_table_no_panic() {
        let b = backend_with_table("lz_t");
        // 内存表（非 lazy 磁盘表）→ None 或 Some(全行)——产品语义，锁不 panic
        let r = b.lazy_scan_all_rows("lz_t");
        match r {
            Ok(None) => { /* 非 lazy 表，走 eager 路径 */ }
            Ok(Some(rows)) => assert_eq!(rows.len(), 3, "lazy 全行枚举"),
            Err(e) => panic!("已知表不应报错: {e}"),
        }
    }
}

// ========================================================================
// 第十一批洼地清偿：lazy 路由正向面 + backend 杂臂。
//
// 既有 lazy 测试只覆盖 None/未知表负路径——lazy_sources 从未注册，
// build_lazy_stream 的 Some 路径、LazyChunkStream 消费、scan_* 热区尾块、
// WAL replay 三臂、drop/create 守卫、pitr 各臂在 lib 口径整片未覆盖。
// 配方：save（.pax+.pax.idx）→ open_path_lazy 注册 lazy 源 → 逐入口消费。
// ========================================================================
#[cfg(test)]
mod lazy_route_positive_tests {
    use super::super::PaxBackend;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::{
        NumericOrStr, RangeBound, RangeHint, StorageBackend,
    };
    use std::collections::HashMap;
    use std::sync::Arc;

    fn lz_entity() -> EntityDef {
        EntityDef {
            table_name: "users".into(),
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
                FieldDef {
                    name: "age".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn row(id: i64) -> HashMap<String, serde_json::Value> {
        let mut m = HashMap::new();
        m.insert("id".into(), serde_json::json!(id));
        m.insert("name".into(), serde_json::json!(format!("u{id}")));
        m.insert("age".into(), serde_json::json!(20 + id));
        m
    }

    fn drain(
        stream: &Arc<crate::pax_backend::pax_lazy_stream::LazyChunkStream>,
    ) -> Vec<pks_common::storage_backend::ColumnarChunk> {
        let mut out = Vec::new();
        while let Some(chunk) = stream.next_chunk() {
            out.push(chunk.expect("chunk 应 Ok"));
        }
        out
    }

    /// 造 lazy 可开目录：create_table 落 schema json + PaxStreamTableWriter
    /// 流式写 .pax + .pax.idx（save→flush_table_to_file 不产 idx，idx 只在
    /// 流式物化路径产出——这正是 lazy 前置）。
    fn make_lazy_dir(dir: &std::path::Path, n: i64) {
        {
            let b = PaxBackend::new_with_wal(dir).expect("new_with_wal");
            b.create_table(&lz_entity()).unwrap();
        }
        let mut w = crate::pax_backend::utils::pax_stream::PaxStreamTableWriter::create(
            &dir.join("users.pax"),
            &lz_entity(),
            n as u64,
            crate::pax_backend::utils::CompressionAlgo::Lz4,
            true,
        )
        .expect("stream create");
        for i in 0..n {
            w.push_row(
                i,
                serde_json::json!({"id": i, "name": format!("u{i}"), "age": 20 + i}),
            )
            .expect("push_row");
        }
        w.finish().expect("finish（.pax + .pax.idx）");
    }

    /// lazy 端到端：流式落盘（含 idx）→ open_path_lazy 注册 → 子投影流 /
    /// keys-only / 全行枚举 / lazy O(1) 计数逐入口消费。
    #[test]
    fn r22_lazy_e2e_streams_rows_count() {
        let dir = tempfile::tempdir().unwrap();
        make_lazy_dir(dir.path(), 50);
        let b2 = PaxBackend::open_path_lazy(dir.path()).expect("open_path_lazy");
        assert!(b2.has_lazy_scan("users"), "lazy 源应注册");
        assert_eq!(b2.count("users").unwrap(), 50, "lazy O(1) 计数（stable）");

        // 子投影流
        let hints: HashMap<String, RangeHint> = HashMap::new();
        let (stream, _parts) = b2
            .lazy_chunk_stream("users", &["name".to_string()], &hints)
            .expect("stream")
            .expect("lazy 表应 Some");
        let chunks = drain(&stream);
        let total: usize = chunks.iter().map(|c| c.keys.len()).sum();
        assert_eq!(total, 50, "子投影流行数守恒");
        assert!(!chunks.is_empty() && chunks[0].columns.len() == 1, "投影应只含 name");

        // keys-only（COUNT(*) 零列跳帧）
        let (ks, _) = b2
            .lazy_chunk_stream_keys_only("users", &hints)
            .expect("keys only")
            .expect("Some");
        let kt: usize = drain(&ks).iter().map(|c| c.keys.len()).sum();
        assert_eq!(kt, 50);

        // 全行枚举（DELETE/UPDATE 行集用）
        let rows = b2.lazy_scan_all_rows("users").expect("rows").expect("Some");
        assert_eq!(rows.len(), 50);
        assert!(rows.iter().all(|r| r.values.len() == 3), "全字段行");
    }

    /// lazy 开库后写入：delta 尾块并入流 + 主键 hint 剪枝 + scan_columns_iter
    /// 的 lazy Some 臂。
    #[test]
    fn r22_lazy_delta_tail_hints_iter() {
        let dir = tempfile::tempdir().unwrap();
        make_lazy_dir(dir.path(), 30);
        let b2 = PaxBackend::open_path_lazy(dir.path()).expect("open lazy");
        // delta 尾：lazy 开库后写入（WAL 记账 + delta 表 buffer）
        b2.insert("users", 100, row(100)).unwrap();

        let hints: HashMap<String, RangeHint> = HashMap::new();
        let (stream, _) = b2
            .lazy_chunk_stream("users", &[], &hints)
            .expect("stream")
            .expect("Some");
        let mut keys = std::collections::HashSet::new();
        for ch in drain(&stream) {
            keys.extend(ch.keys);
        }
        assert!(keys.contains(&100), "delta 尾行应入流");
        assert_eq!(keys.len(), 31, "stable 30 + delta 1（覆盖语义去重）");

        // 主键范围 hint：块级剪枝契约（v1 整块粒度——块 key 区间与窗口无交
        // 才跳块，"多扫不算错、漏扫才是错"）。窗口取块外 500..=600 →
        // stable 块 [0,29] 整块剪掉；delta 尾行 100 也在窗外被 key_range
        // 行过滤（尾块只是不参与块级 zone-map 剪枝，行过滤仍生效）。
        let mut rng: HashMap<String, RangeHint> = HashMap::new();
        rng.insert(
            "id".into(),
            RangeHint {
                low: Some(RangeBound::Inclusive(NumericOrStr::I64(500))),
                high: Some(RangeBound::Inclusive(NumericOrStr::I64(600))),
            },
        );
        let (stream, _) = b2
            .lazy_chunk_stream("users", &[], &rng)
            .expect("stream")
            .expect("Some");
        let mut pruned = Vec::new();
        for ch in drain(&stream) {
            pruned.extend(ch.keys);
        }
        pruned.sort();
        assert!(pruned.is_empty(), "窗外整块与尾行均应被剪：{pruned:?}");

        // scan_columns_iter：lazy 表走 LazyChunkIter Some 臂
        let (iter, _p) = StorageBackend::scan_columns_iter(&b2, "users", &[], &hints)
            .expect("iter")
            ;
        let mut n = 0;
        for ch in iter {
            n += ch.expect("iter chunk").keys.len();
        }
        assert_eq!(n, 31);
    }

    /// 热区尾块三兄弟 + update_atomic 位点 + RMW 回退 + count 回退 + 配置委托。
    #[test]
    fn r22_hot_tail_and_misc_arms() {
        let dir = tempfile::tempdir().unwrap();
        let b = PaxBackend::new_with_wal(dir.path()).expect("new");
        b.create_table(&lz_entity()).unwrap();
        for i in 0..10 {
            b.insert("users", i, row(i)).unwrap();
        }
        // bitcask 热区直写（不经 pax 表）
        for i in 10..13 {
            b.insert_binary(
                "users",
                i,
                &[
                    pks_common::value::CompactValue::I64(i),
                    pks_common::value::CompactValue::String(format!("hot{i}")),
                    pks_common::value::CompactValue::I64(20 + i),
                ],
            )
            .unwrap();
        }

        // scan_columns / pruned / keys_pruned：热区投影行 + 尾块追加臂
        let hints: HashMap<String, RangeHint> = HashMap::new();
        let total: usize = b
            .scan_columns("users", &[])
            .unwrap()
            .iter()
            .map(|c| c.keys.len())
            .sum();
        assert_eq!(total, 13, "pax 10 + 热区 3");
        let total: usize = b
            .scan_columns_pruned("users", &[], &hints)
            .unwrap()
            .iter()
            .map(|c| c.keys.len())
            .sum();
        assert_eq!(total, 13);
        let total: usize = b
            .scan_keys_pruned("users", &hints)
            .unwrap()
            .iter()
            .map(|c| c.keys.len())
            .sum();
        assert_eq!(total, 13);

        // update_atomic 命中 bitcask 键 → 热区同步原子更新臂
        let mut patch = HashMap::new();
        patch.insert("age".to_string(), serde_json::json!(99));
        b.update_atomic_with_txn("users", 11, &patch, None).unwrap();
        let r11 = b.get("users", 11).unwrap().expect("key 11");
        assert_eq!(r11.get("age").unwrap().as_i64(), Some(99));

        // RMW 回退：bitcask 已有键整行 insert → update_row false → insert_row
        // （get/scan 语义下热区 LWW 覆盖 pax 同键行，读回仍见 hot 值——
        //  本断言钉的是"回退追加已发生且不 panic"，覆盖语义属既有契约）
        b.insert("users", 12, row(12)).unwrap();
        let r12 = b.get("users", 12).unwrap().expect("key 12");
        assert_eq!(r12.get("name").unwrap().as_str(), Some("hot12"), "热区 LWW 覆盖");

        // count 回退：表不在 pax tables → bitcask 行数兜底
        assert_eq!(b.count("ghost_table").unwrap(), 0);
        // 配置委托 get_compression_enabled
        let _ = b.get_compression_enabled();
        // inject_entity_graph（放最后：整图替换）
        b.inject_entity_graph(Arc::new(dashmap::DashMap::new()));
    }

    /// WAL replay 三臂：无 .pax 开库 → schema 自动建表 + Insert/Update/Delete
    /// 重放终态守恒。
    #[test]
    fn r22_wal_replay_reopen_arms() {
        let dir = tempfile::tempdir().unwrap();
        {
            let b = PaxBackend::new_with_wal(dir.path()).expect("new");
            b.create_table(&lz_entity()).unwrap();
            b.insert("users", 1, row(1)).unwrap();
            b.insert("users", 2, row(2)).unwrap();
            let mut upd = row(1);
            upd.insert("name".to_string(), serde_json::json!("updated"));
            b.insert("users", 1, upd).unwrap();
            b.delete("users", 2).unwrap();
            // 不 save：全部只存在于 WAL
        }
        let b2 = PaxBackend::open_path(dir.path()).expect("open（WAL replay）");
        let r1 = b2.get("users", 1).unwrap().expect("key 1 重放");
        assert_eq!(r1.get("name").unwrap().as_str(), Some("updated"), "Update 重放");
        assert!(b2.get("users", 2).unwrap().is_none(), "Delete 重放");
        assert!(b2.get("users", 3).unwrap().is_none());
    }

    /// drop_table 物理删除失败显式报错 + create_table schemas 目录创建失败被吞。
    #[test]
    fn r22_drop_create_file_guards() {
        let dir = tempfile::tempdir().unwrap();
        // .pax 是目录 → remove_file 非 NotFound → Err（表复活告警路径）
        std::fs::create_dir_all(dir.path().join("t1.pax")).unwrap();
        let b = PaxBackend::new_with_wal(dir.path()).expect("new");
        assert!(b.drop_table("t1").is_err(), ".pax 删除失败应显式报错");

        // schema json 是目录 → schema 删除失败 Err
        std::fs::create_dir_all(dir.path().join("schemas/t2.json")).unwrap();
        assert!(b.drop_table("t2").is_err(), "schema 删除失败应显式报错");

        // schemas 路径被文件占用 → create_dir_all 失败被吞（create_table 仍 Ok）
        std::fs::remove_dir_all(dir.path().join("schemas")).unwrap();
        std::fs::write(dir.path().join("schemas"), b"occupied").unwrap();
        b.create_table(&lz_entity()).unwrap();
    }

    /// pitr_scan_as_of：as_of 过滤臂 / Delete 按 LSN 生效 / 撕裂尾帧截停。
    #[test]
    fn r22_pitr_as_of_arms() {
        let dir = tempfile::tempdir().unwrap();
        {
            let b = PaxBackend::new_with_wal(dir.path()).expect("new");
            b.create_table(&lz_entity()).unwrap();
            b.insert("users", 1, row(1)).unwrap();
            b.insert("users", 2, row(2)).unwrap();
            let mut upd = row(1);
            upd.insert("name".to_string(), serde_json::json!("asof"));
            b.insert("users", 1, upd).unwrap();
            b.delete("users", 2).unwrap();
        }
        let b2 = PaxBackend::open_path(dir.path()).expect("open");

        // as_of=0：所有 LSN 被过滤
        let rows = b2.pitr_scan_as_of("users", 0).unwrap();
        assert!(rows.is_empty(), "as_of=0 应全过滤");
        // as_of=MAX：Insert/Update/Delete 按序重放，终态 = key1 更新值
        let rows = b2.pitr_scan_as_of("users", u64::MAX).unwrap();
        assert_eq!(rows.len(), 1, "delete 后应只剩 key 1");
        assert_eq!(rows[0].get("name").unwrap().as_str(), Some("asof"));

        // 撕裂尾帧：坏帧截停重放，前缀状态完整返回
        drop(b2);
        let wal = dir.path().join("pax.wal");
        assert!(wal.exists(), "WAL 文件应存在");
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&wal).unwrap();
        f.write_all(&[0xFF, 0x00, 0xEE, 0x11]).unwrap();
        drop(f);
        let b3 = PaxBackend::open_path(dir.path()).expect("reopen");
        let rows = b3.pitr_scan_as_of("users", u64::MAX).unwrap();
        assert_eq!(rows.len(), 1, "撕裂帧前缀重放不受影响");
        assert_eq!(rows[0].get("name").unwrap().as_str(), Some("asof"));
    }
}
