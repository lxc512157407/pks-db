//! ddl 域方法体（自 backend_impl.rs 抽壳下沉，方法体 1:1）。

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
    pub(crate) fn as_any__shell(&self) -> &dyn std::any::Any {
        self
    }

    pub(crate) fn open__shell(&self, path: &Path) -> PksResult<()> {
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
                        && let Ok(entity) =
                            serde_json::from_str::<pks_common::entity::EntityDef>(&json)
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

    pub(crate) fn create_table__shell(&self, entity: &EntityDef) -> PksResult<()> {
        // 硬化：表名路径遍历校验（defense-in-depth，与 validate_request 互补）。
        // 系统变体：放行 SYSTEM_TABLES 白名单精确表名（内部 ensure 路径建
        // `__audit_log`/`__pks_identity_links` 等；用户仿冒 `__fake` 仍拒）。
        // Plan34 S3-b：DSQP 校验已 crate 化（pks-protocol），storage 直引跨 crate 路径
        pks_protocol::validate::validate_table_name_system(&entity.table_name)?;

        // 同步在 bitcask 热区创建 namespace（insert/get/scan 需要）。
        // already-exists 容忍（G-10 reopen 修复）：bitcask（vlog/journal）与
        // pax.wal 双存储源的固化时序不同步——会话末尾若 bitcask 已固化 CREATE
        // 而 pax.wal 尚未固化，reopen 重放后 bitcask.entity_graph 已有该表而
        // PaxBackend.tables 尚未注册；此时 recover_from_disk 的 create_table 会
        // 撞上 bitcask "already exists"，若直接报错会被 recover 的 ValidationError
        // 容忍分支吞掉 → 表永久缺 tables 注册 → scan "table not found"（G-10
        // drop+重建+reopen 测试数字级实锤，成败 50/50 flaky）。
        // 处置：bitcask 已有 + tables 没有 = 半注册状态，补齐 tables 注册继续；
        // bitcask 已有 + tables 也有 = 真正的重复建表，保持报错语义。
        if let Err(pks_common::error::PksError::ValidationError(msg)) =
            pks_common::storage_backend::StorageBackend::create_table(&self.bitcask, entity)
        {
            if self.tables.contains_key(&entity.table_name) {
                return Err(pks_common::error::PksError::ValidationError(msg));
            }
            tracing::info!(
                table = %entity.table_name,
                "create_table: bitcask namespace already exists but pax tables missing (reopen half-registered), re-registering"
            );
        }

        self.tables.insert(
            entity.table_name.clone(),
            Arc::new(self.create_pax_table(entity)),
        );
        // B48（BATCH-47 🔴-3）：表纪元递增——同表名的 DROP/重建循环由此推进
        // 纪元，rotate 关键段首尾校验不一致即丢弃旋转产物（防旧行进新表）
        {
            let mut e = self
                .table_epochs
                .entry(entity.table_name.clone())
                .or_insert(0);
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
                // B50: 写失败必须返回错误（铁律 7），否则 WAL replay 找不到 schema 导致数据错乱。
                // G-02 加固（2026-10-09）：非原子 fs::write 崩溃在写中途会留半截
                // JSON → reopen 解析失败。换 pks_atomic_write（tmp+rename，🟠-6）。
                pks_common::io_util::pks_atomic_write(&schema_path, json.as_bytes())
                    .map_err(PksError::Io)?;
            }
        }
        Ok(())
    }

    pub(crate) fn drop_table__shell(&self, table: &str) -> PksResult<()> {
        // 硬化：表名路径遍历校验（defense-in-depth）
        pks_protocol::validate::validate_table_name(table)?;
        // plan64：DROP 清快照链（manifest 清空 + 代际文件删除）。失败仅 warn
        // ——表本体删除是正确性面，快照链是回溯增强面；残留 manifest 指向已
        // 消失的表，AS OF 读会因基线缺失报错而非静默错数。
        if let Err(e) = self.drop_table_snapshot_chain(table) {
            tracing::warn!(table, error = %e, "drop_table: snapshot chain cleanup failed (orphan manifests remain)");
        }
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
                eprintln!(
                    "B48-PROBE drop-recheck table={table} leftover={}",
                    leftover.len()
                );
            }
            if !leftover.is_empty() {
                tracing::warn!(
                    table = %table,
                    leftover = leftover.len(),
                    "drop_table: bitcask recheck found leftovers, cleaning up"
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
                        "drop_table: leftovers persist after cleanup (journal append failing?) — manual intervention required"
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
                tracing::warn!(path = %pax_path.display(), error = %e, "drop_table: failed to delete .pax (table may resurrect, manual cleanup required)");
                return Err(PksError::Io(e));
            }
            let schema_path = self
                .data_dir
                .join("schemas")
                .join(format!("{}.json", table));
            if let Err(e) = std::fs::remove_file(&schema_path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(path = %schema_path.display(), error = %e, "drop_table: failed to delete schema json (table definition may resurrect, manual cleanup required)");
                return Err(PksError::Io(e));
            }
        }
        Ok(())
    }

    pub(crate) fn rename_table__shell(&self, old: &str, new: &str) -> PksResult<()> {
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
        // 🔴 双通道 schema 同步（2026-10-08 簇 A 修复，add/drop column 同款修复序）：
        // bitcask rename 只迁 namespace（行 bytes 随迁），但热区读路径的**字段
        // 名映射**来自 ns schema——不重注册则新名点查命中行却反串化出 0 列
        // （get Some(0 列)→DF eager 全表 0 行，rename_table_basic 实锤）。
        // sync_entity_graph 把含新表名的 entity 重新注入 bitcask，update_ns_schema
        // 按 entity 注册新 namespace 的字段映射。
        self.sync_entity_graph();
        self.bitcask.update_ns_schema(new)?;
        Ok(())
    }

    pub(crate) fn alter_rename_column__shell(
        &self,
        table: &str,
        old: &str,
        new: &str,
    ) -> PksResult<()> {
        let table_arc = self
            .tables
            .get(table)
            .map(|t| t.clone())
            .ok_or_else(|| PksError::TableNotFound(table.to_string()))?;
        let mut pax = table_arc.lock();
        pax.rename_column(old, new)?;

        // 🔴 修复（RENAME COLUMN 热区 schema 同步）：同 alter_add_column__shell，
        // 先重同步 bitcask 的 entity_graph，确保热写路径 cached_field_names 与
        // update_ns_schema 注册的是最新字段名（rename 后旧名已不存在）。
        self.sync_entity_graph();
        // bitcask 热区 schema 同步
        self.bitcask.update_ns_schema(table)?;
        Ok(())
    }

    pub(crate) fn alter_add_column__shell(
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

        // 🔴 修复（ALTER ADD COLUMN 后写新列值丢失）：PaxTable 的 field_names 已
        // 追加新列，但 bitcask 热区的 entity_graph 是 build 期 `sync_entity_graph`
        // 注入的快照（与 PaxBackend.entity_graph / PksDb.entity_graph 同源，但 ALTER
        // 只改了 PksDb 侧、未重新同步），故 bitcask 的 entity_graph 仍缺新列。
        // `update_ns_schema` 据此注册了缺列的 namespace schema，热写路径
        // `cached_field_names` 也据此装配 Row——新列值（位置越界无名字映射）被
        // 静默丢弃，`SELECT *` 回读不到。此处先 `sync_entity_graph()` 把已含新列的
        // PaxBackend.entity_graph 重新注入 bitcask，再 `update_ns_schema`，使
        // 热区 schema 与写路径缓存都包含新列。
        self.sync_entity_graph();
        // bitcask 热区 schema 同步
        self.bitcask.update_ns_schema(table)?;
        Ok(())
    }

    pub(crate) fn alter_drop_column__shell(&self, table: &str, column: &str) -> PksResult<()> {
        // 🔴 热区排干先行（2026-10-08 簇 B 修复）：热区行按 V3 **槽位**编码
        // （第 i 槽 = 写入时 schema 第 i 列），摘列后 ns schema 变 N-1 列而
        // 旧 bytes 仍 N 槽——按位反串化会把被删列之后的列整体错位前移
        // （c 读到 b 的值，drop_middle_column 实锤 22/55/88 vs 33/66/99）。
        // 摘列前 rotate 把热区行全部物化进 pax 块（列存可物理摘列，
        // drop_column 逐块摘数组即正确），热区空 = 无错位 bytes 残留。
        // 与 alter_column_type__shell 的排干序同款（那边防旧型遮蔽，
        // 这里防槽位错位——同一"DDL 前排干热区"纪律）。
        self.rotate_hot_to_cold_force(table)?;
        let table_arc = self
            .tables
            .get(table)
            .map(|t| t.clone())
            .ok_or_else(|| PksError::TableNotFound(table.to_string()))?;
        let mut pax = table_arc.lock();
        pax.drop_column(column)?;

        // 🔴 修复（DROP COLUMN 热区 schema 同步）：同 alter_add_column__shell，
        // 先重同步 bitcask 的 entity_graph，使热写路径与 update_ns_schema 注册
        // 的是摘列后的最新字段名（避免残留被删列名导致映射错位）。
        self.sync_entity_graph();
        // bitcask 热区 schema 同步
        self.bitcask.update_ns_schema(table)?;
        Ok(())
    }

    pub(crate) fn inject_entity_graph__shell(
        &self,
        entity_graph: Arc<dashmap::DashMap<String, EntityDef>>,
    ) {
        *self.entity_graph.write() = entity_graph;
    }

    pub(crate) fn table_has_field__shell(&self, table: &str, field: &str) -> bool {
        self.entity_graph_arc()
            .get(table)
            .is_some_and(|e| e.fields.iter().any(|f| f.name == field))
    }

    /// plan60 G-02（plan61 §六.2）：ALTER COLUMN TYPE backend 壳。
    ///
    /// 顺序契约（热区先行）：
    /// 1. `rotate_hot_to_cold_force`：把 bitcask 热区该表行全部旋转进 pax 块
    ///    ——热区行按旧类型编码，留在热区 = 漏网旧值（读侧混型）；
    /// 2. PaxTable::alter_column_type：全块+写缓冲区重编码（含刚旋入的行）；
    /// 3. sync_entity_graph + update_ns_schema：engine 侧 entity（PksDb 先行
    ///    改 FieldType）与 bitcask 写路径缓存同步到新类型。
    /// 事务拒绝：与 recluster_table_by_pk 同款（活跃事务的 workspace 快照
    /// 按旧类型物化，重编码后 flush 会写回旧型值）——engine 层 alter_table
    /// 持 schema_lock 已串行化 DDL，此处再守 storage 层事务面。
    pub fn alter_column_type__shell(
        &self,
        table: &str,
        column: &str,
        new_type: &pks_common::entity::FieldType,
        using_cast: bool,
    ) -> PksResult<()> {
        if !self.transactions.read().is_empty() {
            return Err(PksError::TransactionError(format!(
                "ALTER COLUMN TYPE on '{table}' rejected: active transaction in progress"
            )));
        }
        // 1. 热区排干（行按旧类型编码，须先进 pax 统一重编码）
        self.rotate_hot_to_cold_force(table)?;
        // 2. 全块 + 写缓冲区重编码
        let table_arc = self
            .tables
            .get(table)
            .map(|t| t.clone())
            .ok_or_else(|| PksError::TableNotFound(table.to_string()))?;
        let mut pax = table_arc.lock();
        pax.alter_column_type(column, new_type, using_cast)?;
        // 热区残留键集（块 keys 权威清单，锁内一次性收集，见下）
        let hot_keys: Vec<i64> = {
            let mut keys: Vec<i64> = pax.blocks.iter().flat_map(|b| b.keys.iter().copied()).collect();
            keys.sort_unstable();
            keys.dedup();
            keys
        };
        drop(pax);
        // 3. 🔴 热区残留清理（本操作的正确性要件，非可选优化）：
        //    rotate 把行搬进 pax 后 **bitcask record_cache / 墓碑链上仍留着
        //    旧型 Row**（rotate.rs:38「数据仍在 bitcask 墓碑清理链上」），而
        //    `get__shell` 的 bitcask 命中（record_cache 优先于 engine）即返回
        //    （read.rs:51-56，无 merge 覆写）——旧型行把重编码后的 pax 行遮死
        //    （get 恒读旧型，scan 走 merge_rows_by_key LWW 却读新型，两侧撕裂）。
        //    注：bitcask scan 已被 rotate 清空（count=0）拿不到键集——改用
        //    lock 内收集的 pax 块 keys 为清单，逐键 StorageBackend::delete
        //    （设 tombstone + 清 record_cache），pax 是重编码后唯一权威。
        for key in hot_keys {
            let _ = pks_common::storage_backend::StorageBackend::delete(&self.bitcask, table, key);
        }
        // 4. entity_graph 类型槽同步（storage 侧 graph 与 pax field_types
        //    同源）：engine 层 PksDb alter 接线已改 PksDb 侧 graph，但
        //    *storage 侧 graph* 是给 open_path 恢复（schemas/*.json）与
        //    bitcask 反串化用的另一份快照——不更新则 a) save 落盘的 schema
        //    是旧型（重启后 pax 块新数据 vs schema 旧型错配）；b) 本 backend
        //    自身 graph 与 pax 撕裂。此处就地改字段类型槽（列名/索引不动）。
        {
            let eg = self.entity_graph_arc();
            if let Some(mut entity) = eg.get(table).map(|e| (*e).clone())
                && let Some(field) = entity
                    .fields
                    .iter_mut()
                    .find(|f| f.name == column)
            {
                field.field_type = new_type.clone();
                eg.insert(table.to_string(), entity);
            }
        }
        // 5. 双通道 schema 同步（add/drop column 同款修复序）
        // 故障注入（failpoints feature，G-02 崩溃安全验证）：物理重编码完成后、
        // schema 双通道同步前失败——重开（WAL replay / bitcask 反串化）必须
        // 以 pax 重编码后的新类型为准，不得出现旧型 schema 复活。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("pax_alter_type_schema_sync", |_| {
            Err(PksError::Io(std::io::Error::new(
                std::io::ErrorKind::Other,
                "injected pax_alter_type_schema_sync failure",
            )))
        });
        self.sync_entity_graph();
        self.bitcask.update_ns_schema(table)?;
        Ok(())
    }
}
