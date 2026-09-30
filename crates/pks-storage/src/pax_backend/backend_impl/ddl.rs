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

        // 同步在 bitcask 热区创建 namespace（insert/get/scan 需要）
        pks_common::storage_backend::StorageBackend::create_table(&self.bitcask, entity)?;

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
                // B50: 写失败必须返回错误（铁律 7），否则 WAL replay 找不到 schema 导致数据错乱
                std::fs::write(&schema_path, json).map_err(PksError::Io)?;
            }
        }
        Ok(())
    }

    pub(crate) fn drop_table__shell(&self, table: &str) -> PksResult<()> {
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

        // bitcask 热区 schema 同步
        self.bitcask.update_ns_schema(table)?;
        Ok(())
    }

    pub(crate) fn alter_drop_column__shell(&self, table: &str, column: &str) -> PksResult<()> {
        let table_arc = self
            .tables
            .get(table)
            .map(|t| t.clone())
            .ok_or_else(|| PksError::TableNotFound(table.to_string()))?;
        let mut pax = table_arc.lock();
        pax.drop_column(column)?;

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
}
