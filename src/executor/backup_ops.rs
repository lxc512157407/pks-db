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

use super::DsqpExecutor;
use super::VECTOR_STORES;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use parking_lot::Mutex as PLMutex;
use serde_json::json;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;

/// 表数据段：表名、向量数、向量列表、元数据列表
type TableSection = (String, usize, Vec<(u64, Vec<f32>)>, Vec<Option<Vec<u8>>>);

impl DsqpExecutor {
    /// 执行备份操作（二进制格式）
    pub fn execute_backup(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let path_str = req
            .backup_path
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("Backup 需要 backup_path 字段".into()))?;
        let path = Path::new(path_str);

        let stores = VECTOR_STORES
            .read()
            .map_err(|e| PksError::Internal(format!("获取向量索引读锁失败: {}", e)))?;

        // 先刷盘 KV 数据
        self.storage.flush()?;

        // 写入二进制备份文件
        let file = std::fs::File::create(path)
            .map_err(|e| PksError::Internal(format!("创建备份文件失败: {}", e)))?;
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

        let entity_names = crate::entity::list_entities();
        let entity_defs: Vec<crate::entity::EntityDef> = entity_names
            .iter()
            .filter_map(|name| crate::entity::get_entity(name).map(|e| e.clone()))
            .collect();
        Self::write_entity_section(&mut w, &entity_defs)?;
        let total_kv_rows = self.write_kv_section(&mut w, &entity_names)?;
        // B14: 写入 v3 扩展段（KG 三元组 + 文本索引表名 + 图流边）
        let (kg_triples, text_tables, graph_edges) = self.write_v3_extra_sections(&mut w)?;
        w.flush()
            .map_err(|e| PksError::Internal(format!("刷盘失败: {}", e)))?;

        // M8 修复：写入 SHA256 校验和到文件末尾
        // 关闭 BufWriter 以确保所有数据写入文件
        drop(w);

        // 重新读取文件内容计算 SHA256
        let content = std::fs::read(path).map_err(|e| PksError::Internal(format!("读取备份文件失败: {}", e)))?;
        let checksum = crate::crypto::sm3::Sm3Hash::hash(&content);

        // 追加校验和到文件末尾
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .map_err(|e| PksError::Internal(format!("打开备份文件失败: {}", e)))?;
        file.write_all(&checksum).map_err(|e| PksError::Internal(format!("写入校验和失败: {}", e)))?;
        file.flush().map_err(|e| PksError::Internal(format!("刷盘校验和失败: {}", e)))?;

        tracing::info!(
            entities = entity_defs.len(),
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
                ("entities".into(), json!(entity_defs.len())),
                ("kv_rows".into(), json!(total_kv_rows)),
                ("kg_triples".into(), json!(kg_triples)),
                ("text_tables".into(), json!(text_tables)),
                ("graph_edges".into(), json!(graph_edges)),
            ])],
            Some(stores.len() as u64),
        ))
    }

    /// 写入 Entity 定义段到主备份文件
    fn write_entity_section<W: Write>(
        w: &mut W,
        defs: &[crate::entity::EntityDef],
    ) -> PksResult<()> {
        w.write_all(&(defs.len() as u32).to_le_bytes())?;
        for def in defs {
            let json = serde_json::to_vec(def)
                .map_err(|e| PksError::Internal(format!("Entity 序列化失败: {}", e)))?;
            w.write_all(&(json.len() as u32).to_le_bytes())?;
            w.write_all(&json)?;
        }
        Ok(())
    }

    /// 写入 KV 行数据段到主备份文件
    fn write_kv_section<W: Write>(&self, w: &mut W, tables: &[String]) -> PksResult<u64> {
        let mut total_rows = 0u64;
        w.write_all(&(tables.len() as u32).to_le_bytes())?;
        for table_name in tables {
            let rows = self.storage.scan(table_name)?;
            let name_bytes = table_name.as_bytes();
            w.write_all(&(name_bytes.len() as u32).to_le_bytes())?;
            w.write_all(name_bytes)?;
            w.write_all(&(rows.len() as u32).to_le_bytes())?;
            for row in &rows {
                let row_bytes =
                    crate::storage::bitcask_backend::serialize::serialize_row(row, table_name);
                w.write_all(&row.key.to_le_bytes())?;
                w.write_all(&(row_bytes.len() as u32).to_le_bytes())?;
                w.write_all(&row_bytes)?;
            }
            total_rows += rows.len() as u64;
        }
        Ok(total_rows)
    }

    /// 写入单个表的二进制数据
    fn write_table_section<W: Write>(
        w: &mut W,
        table_name: &str,
        dim: usize,
        snapshot: &[(u64, Vec<f32>)],
        store: &crate::storage::vector::VectorStore,
    ) -> PksResult<()> {
        let name_bytes = table_name.as_bytes();
        w.write_all(&(name_bytes.len() as u32).to_le_bytes())
            .map_err(Self::io_err)?;
        w.write_all(name_bytes).map_err(Self::io_err)?;
        w.write_all(&(dim as u32).to_le_bytes())
            .map_err(Self::io_err)?;
        w.write_all(&(snapshot.len() as u32).to_le_bytes())
            .map_err(Self::io_err)?;

        for (id, vec) in snapshot {
            w.write_all(&id.to_le_bytes()).map_err(Self::io_err)?;
            for &v in vec {
                w.write_all(&v.to_le_bytes()).map_err(Self::io_err)?;
            }
            // 存储二进制元数据（而非 JSON）
            let meta_raw = store.get_metadata_raw(*id);
            if let Some(raw) = meta_raw {
                w.write_all(&(raw.len() as u32).to_le_bytes())
                    .map_err(Self::io_err)?;
                w.write_all(raw).map_err(Self::io_err)?;
            } else {
                w.write_all(&0u32.to_le_bytes()).map_err(Self::io_err)?;
            }
        }
        Ok(())
    }

    /// 执行恢复操作（二进制格式）
    pub fn execute_restore(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let path_str = req
            .backup_path
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("Restore 需要 backup_path 字段".into()))?;
        let path = Path::new(path_str);

        // M8 修复：验证备份文件 SHA256 校验和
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
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let num_tables = u32::from_le_bytes(buf4) as usize;

        // 恢复向量索引
        let mut stores = VECTOR_STORES
            .write()
            .map_err(|e| PksError::Internal(format!("获取向量索引写锁失败: {}", e)))?;

        let mut total_restored = 0usize;
        for _ in 0..num_tables {
            let (table_name, dim, vectors, metas) = Self::read_table_section(&mut r)?;
            let store_entry = stores.entry(table_name.clone()).or_insert_with(|| {
                Arc::new(PLMutex::new(
                    crate::storage::vector::VectorStore::new_featured(dim),
                ))
            });
            let mut store = store_entry.lock();

            // 清除旧数据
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
            Self::read_entity_section(&mut r)?;
            total_kv_restored = self.read_kv_section(&mut r)?;
        }

        // B14: version 3 — 恢复 KG 三元组 + 重建 TextIndex + 恢复 GraphIndex
        if version >= 3 {
            total_kg_triples = Self::read_kg_section(&mut r)?;
            let restored_tables = crate::entity::list_entities();
            total_text_rebuilt = self.rebuild_text_indexes(&mut r, &restored_tables)?;
            total_graph_edges = Self::read_graph_edges(&mut r)?;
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

    /// 从主备份文件读取 Entity 定义段
    fn read_entity_section<R: Read>(r: &mut R) -> PksResult<()> {
        let mut buf4 = [0u8; 4];
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let count = u32::from_le_bytes(buf4) as usize;
        for _ in 0..count {
            r.read_exact(&mut buf4).map_err(Self::io_err)?;
            let len = u32::from_le_bytes(buf4) as usize;
            let mut json = vec![0u8; len];
            r.read_exact(&mut json).map_err(Self::io_err)?;
            let def: crate::entity::EntityDef = serde_json::from_slice(&json)
                .map_err(|e| PksError::Internal(format!("Entity 反序列化失败: {}", e)))?;
            crate::entity::register_entity(def);
        }
        Ok(())
    }

    /// 从主备份文件读取并恢复 KV 行数据段
    fn read_kv_section<R: Read>(&self, r: &mut R) -> PksResult<u64> {
        let mut total = 0u64;
        let mut buf4 = [0u8; 4];
        let mut buf8 = [0u8; 8];
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let table_count = u32::from_le_bytes(buf4) as usize;
        for _ in 0..table_count {
            r.read_exact(&mut buf4).map_err(Self::io_err)?;
            let name_len = u32::from_le_bytes(buf4) as usize;
            let mut name_buf = vec![0u8; name_len];
            r.read_exact(&mut name_buf).map_err(Self::io_err)?;
            let table_name = String::from_utf8(name_buf)
                .map_err(|e| PksError::Internal(format!("表名解码失败: {}", e)))?;
            r.read_exact(&mut buf4).map_err(Self::io_err)?;
            let row_count = u32::from_le_bytes(buf4) as usize;
            for _ in 0..row_count {
                r.read_exact(&mut buf8).map_err(Self::io_err)?;
                let key = i64::from_le_bytes(buf8);
                r.read_exact(&mut buf4).map_err(Self::io_err)?;
                let row_len = u32::from_le_bytes(buf4) as usize;
                let mut row_bytes = vec![0u8; row_len];
                r.read_exact(&mut row_bytes).map_err(Self::io_err)?;
                if let Some(row) = crate::storage::bitcask_backend::serialize::deserialize_row(
                    &row_bytes,
                    &table_name,
                ) {
                    let values: Vec<crate::storage::pks_backend::CompactValue> =
                        row.values.into_vec();
                    self.storage.insert_binary(&table_name, key, &values)?;
                    total += 1;
                }
            }
        }
        Ok(total)
    }

    fn read_table_section<R: Read>(r: &mut R) -> PksResult<TableSection> {
        let mut buf4 = [0u8; 4];
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let name_len = u32::from_le_bytes(buf4) as usize;
        let mut name_buf = vec![0u8; name_len];
        r.read_exact(&mut name_buf).map_err(Self::io_err)?;
        let table_name = String::from_utf8(name_buf)
            .map_err(|e| PksError::Internal(format!("表名解码失败: {}", e)))?;

        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let dim = u32::from_le_bytes(buf4) as usize;
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let num_vectors = u32::from_le_bytes(buf4) as usize;

        let mut vectors = Vec::with_capacity(num_vectors);
        let mut metas = Vec::with_capacity(num_vectors);
        let mut buf8 = [0u8; 8];

        for _ in 0..num_vectors {
            r.read_exact(&mut buf8).map_err(Self::io_err)?;
            let id = u64::from_le_bytes(buf8);
            let mut vec = Vec::with_capacity(dim);
            let mut buf_f = [0u8; 4];
            for _ in 0..dim {
                r.read_exact(&mut buf_f).map_err(Self::io_err)?;
                vec.push(f32::from_le_bytes(buf_f));
            }
            r.read_exact(&mut buf4).map_err(Self::io_err)?;
            let meta_len = u32::from_le_bytes(buf4) as usize;
            let meta = if meta_len > 0 {
                let mut meta_buf = vec![0u8; meta_len];
                r.read_exact(&mut meta_buf).map_err(Self::io_err)?;
                Some(meta_buf)
            } else {
                None
            };
            vectors.push((id, vec));
            metas.push(meta);
        }

        Ok((table_name, dim, vectors, metas))
    }

    pub(super) fn io_err(e: std::io::Error) -> PksError {
        PksError::Internal(format!("IO 错误: {}", e))
    }
}
