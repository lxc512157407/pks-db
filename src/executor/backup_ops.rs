//! 备份/恢复模块 - 向量索引持久化与恢复
//!
//! 职责：
//! 1. Backup: 导出所有向量存储快照到指定路径
//! 2. Restore: 从备份文件恢复向量索引
//!
//! 设计说明：
//! - KV 数据由 Bitcask 引擎自行持久化（flush + open_path）
//! - 向量索引存储在全局内存状态中（VECTOR_STORES），需要单独备份
//! - 备份格式为二进制（遵循铁律一：二进制优先）
//!
//! 二进制格式 (.pksb):
//!   [Header]
//!     magic:      [4] "PKSB"
//!     version:    [4] u32 LE (3)
//!     num_tables: [4] u32 LE
//!   [Table Section] (repeated for each table)
//!     table_name_len: [4] u32 LE
//!     table_name:     [table_name_len] UTF-8
//!     dim:            [4] u32 LE
//!     num_vectors:    [4] u32 LE
//!     [Vector Section] (repeated for each vector)
//!       id:           [8] u64 LE
//!       vector_data:  [dim * 4] f32 LE
//!       meta_len:     [4] u32 LE (0 = no metadata)
//!       meta_data:    [meta_len] UTF-8
//!   [Entity Section] (version >= 2)
//!   [KV Section] (version >= 2)
//!   [KG Section] (version >= 3, B14)
//!     num_graphs + 每图谱名 + Triple JSON
//!   [TextIndex Section] (version >= 3, B14)
//!     num_tables + 表名列表（恢复时从 KV 重建索引）
//!   [GraphIndex Section] (version >= 3, B14)
//!     num_tables + 每表名 + EdgeEntry JSON
//!
//! 注意：Table/Entity/KV 各段的二进制读写原语见 backup_helpers.rs；
//! KG/TextIndex/GraphIndex 等 v3 扩展段见 backup_v3_sections.rs。

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use parking_lot::Mutex as PLMutex;
use serde_json::json;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;

impl DsqpExecutor {
    /// 执行备份操作（二进制格式）
    pub fn execute_backup(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let path_str = req
            .backup_path
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("Backup 需要 backup_path 字段".into()))?;
        let path = Path::new(path_str);

        let stores = self
            .vector_stores()
            .read()
            .map_err(|e| PksError::Internal(format!("获取向量索引读锁失败: {}", e)))?;

        // 先刷盘 KV 数据
        self.storage.flush()?;

        // 写入临时文件，全部成功后 rename 到目标路径，避免 checkpoint 中途崩溃留下半写入文件。
        let tmp_path = path.with_extension(format!(
            "{}.tmp",
            path.extension().and_then(|s| s.to_str()).unwrap_or("pksb")
        ));
        let write_result: PksResult<(usize, usize, u64, u64, u32, u64)> = (|| {
            let file = std::fs::File::create(&tmp_path)
                .map_err(|e| PksError::Internal(format!("创建备份临时文件失败: {}", e)))?;
            let mut w = std::io::BufWriter::new(file);

            // 写入头部（B14: version 3 支持 KG/TextIndex/GraphIndex）
            w.write_all(b"PKSB")?;
            w.write_all(&3u32.to_le_bytes())?;
            w.write_all(&(stores.len() as u32).to_le_bytes())?;

            let mut total_vectors = 0usize;
            for (table_name, store) in stores.iter() {
                let store = store.lock();
                let snapshot = store.snapshot();
                let dim = store.dim();
                Self::write_table_section(&mut w, table_name, dim, &snapshot, &store)?;
                total_vectors += snapshot.len();
            }

            let entity_names = crate::entity::list_entities(&self.entity_graph);
            let entity_defs: Vec<crate::entity::EntityDef> = entity_names
                .iter()
                .filter_map(|name| self.entity_graph.get(name).map(|e| e.clone()))
                .collect();
            Self::write_entity_section(&mut w, &entity_defs)?;
            let total_kv_rows = self.write_kv_section(&mut w, &entity_names)?;
            // B14: 写入 v3 扩展段（KG 三元组 + 文本索引表名 + 图流边）
            let (kg_triples, text_tables, graph_edges) = self.write_v3_extra_sections(&mut w)?;
            w.flush()
                .map_err(|e| PksError::Internal(format!("刷盘失败: {}", e)))?;

            // M8 修复：写入 SM3 校验和到文件末尾
            // 关闭 BufWriter 以确保所有数据写入文件
            drop(w);

            // 重新读取临时文件内容计算 SM3
            let content = std::fs::read(&tmp_path)
                .map_err(|e| PksError::Internal(format!("读取备份临时文件失败: {}", e)))?;
            let checksum = crate::crypto::sm3::Sm3Hash::hash(&content);

            // 追加校验和到临时文件末尾
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&tmp_path)
                .map_err(|e| PksError::Internal(format!("打开备份临时文件失败: {}", e)))?;
            file.write_all(&checksum)
                .map_err(|e| PksError::Internal(format!("写入校验和失败: {}", e)))?;
            file.flush()
                .map_err(|e| PksError::Internal(format!("刷盘校验和失败: {}", e)))?;
            drop(file);

            Ok((
                total_vectors,
                entity_defs.len(),
                total_kv_rows,
                kg_triples,
                text_tables,
                graph_edges,
            ))
        })();

        let (total_vectors, entity_count, total_kv_rows, kg_triples, text_tables, graph_edges) =
            match write_result {
                Ok(stats) => stats,
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp_path);
                    return Err(e);
                }
            };

        if let Err(e) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(PksError::Internal(format!("原子替换备份文件失败: {}", e)));
        }

        tracing::info!(
            entities = entity_count,
            rows = total_kv_rows,
            "实体和 KV 行数据已写入主备份文件"
        );

        Ok(DsqpResponse::ok(
            "backup",
            &req.table,
            vec![HashMap::from([
                ("tables".into(), json!(stores.len())),
                ("vectors".into(), json!(total_vectors)),
                ("path".into(), json!(path_str)),
                ("entities".into(), json!(entity_count)),
                ("kv_rows".into(), json!(total_kv_rows)),
                ("kg_triples".into(), json!(kg_triples)),
                ("text_tables".into(), json!(text_tables)),
                ("graph_edges".into(), json!(graph_edges)),
            ])],
            Some(stores.len() as u64),
        ))
    }

    /// 执行恢复操作（二进制格式）
    pub fn execute_restore(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let path_str = req
            .backup_path
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("Restore 需要 backup_path 字段".into()))?;
        let path = Path::new(path_str);

        // M8 修复：验证备份文件 SM3 校验和
        let all_bytes = std::fs::read(path)
            .map_err(|e| PksError::Internal(format!("读取备份文件失败: {}", e)))?;
        if all_bytes.len() < 32 {
            return Err(PksError::Internal("备份文件过小，无法包含校验和".into()));
        }
        let (content, stored_checksum) = all_bytes.split_at(all_bytes.len() - 32);
        let computed_checksum = crate::crypto::sm3::Sm3Hash::hash(content);
        if computed_checksum != stored_checksum {
            return Err(PksError::Internal(
                "备份文件校验和不匹配，文件可能已损坏或被篡改".into(),
            ));
        }

        let mut r = std::io::BufReader::new(std::io::Cursor::new(content));

        let mut total_kv_restored = 0u64;
        let mut total_kg_triples = 0u64;
        let mut total_text_rebuilt = 0u32;
        let mut total_graph_edges = 0u64;

        // 读取头部
        let mut magic = [0u8; 4];
        r.read_exact(&mut magic).map_err(Self::io_err)?;
        if &magic != b"PKSB" {
            return Err(PksError::Internal("无效的备份文件格式".into()));
        }
        let mut buf4 = [0u8; 4];
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let version = u32::from_le_bytes(buf4);
        // B116: 校验版本号合法性（V1-V3），防止恶意文件绕过
        if version == 0 || version > 3 {
            return Err(PksError::Internal(format!(
                "B116: 不支持的备份版本号 {}（仅支持 1-3）",
                version
            )));
        }
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let num_tables = u32::from_le_bytes(buf4) as usize;
        // B114: num_tables 上限校验，防止恶意备份文件导致内存分配失败
        const MAX_RESTORE_TABLES: usize = 10_000;
        if num_tables > MAX_RESTORE_TABLES {
            return Err(PksError::Internal(format!(
                "B114: 备份文件声明 {} 张表，超出上限 {}（文件可能已损坏）",
                num_tables, MAX_RESTORE_TABLES
            )));
        }

        // 恢复向量索引
        let mut stores = self
            .vector_stores()
            .write()
            .map_err(|e| PksError::Internal(format!("获取向量索引写锁失败: {}", e)))?;

        let mut total_restored = 0usize;
        // B115: 两阶段恢复 — 先读取所有表段到内存（失败则提前返回，旧数据未动），
        // 全部读取成功后再清除旧数据并写入新数据，防止 partial restore 导致数据丢失
        let mut table_sections: Vec<(String, usize, Vec<(crate::storage::vector::VectorId, Vec<f32>)>, Vec<Option<Vec<u8>>>)> = Vec::with_capacity(num_tables);
        for _ in 0..num_tables {
            let section = Self::read_table_section(&mut r)?;
            table_sections.push(section);
        }

        // 所有表段读取成功，开始写入（清除旧数据 + 插入新数据）
        for (table_name, dim, vectors, metas) in table_sections {
            let store_entry = stores.entry(table_name.clone()).or_insert_with(|| {
                Arc::new(PLMutex::new(
                    crate::storage::vector::VectorStore::new_featured(dim),
                ))
            });
            let mut store = store_entry.lock();

            // B115: 此时所有表段已读取成功，清除旧数据是安全的
            let old_snapshot = store.snapshot();
            for (id, _) in old_snapshot {
                store.remove(id);
            }

            // 直接使用二进制元数据恢复（无需 JSON 转换）
            for (i, (id, vec)) in vectors.iter().enumerate() {
                let meta_raw = metas.get(i).and_then(|m| m.clone());
                store.insert_raw_meta(*id, vec.clone(), meta_raw);
                total_restored += 1;
            }
        }

        if version >= 2 {
            self.read_entity_section(&mut r)?;
            total_kv_restored = self.read_kv_section(&mut r)?;
        }

        // B14: version 3 — 恢复 KG 三元组 + 重建 TextIndex + 恢复 GraphIndex
        if version >= 3 {
            total_kg_triples = self.read_kg_section(&mut r)?;
            total_text_rebuilt = self.rebuild_text_indexes(&mut r)?;
            total_graph_edges = self.read_graph_edges(&mut r)?;
        }

        Ok(DsqpResponse::ok(
            "restore",
            &req.table,
            vec![HashMap::from([
                ("tables".into(), json!(num_tables)),
                ("vectors".into(), json!(total_restored)),
                ("kv_rows".into(), json!(total_kv_restored)),
                ("kg_triples".into(), json!(total_kg_triples)),
                ("text_tables_rebuilt".into(), json!(total_text_rebuilt)),
                ("graph_edges".into(), json!(total_graph_edges)),
            ])],
            Some(num_tables as u64),
        ))
    }
}
