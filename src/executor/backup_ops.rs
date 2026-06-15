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
//!     version:    [4] u32 LE (1)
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

        // 写入头部
        w.write_all(b"PKSB")?;
        w.write_all(&1u32.to_le_bytes())?;
        w.write_all(&(stores.len() as u32).to_le_bytes())?;

        let mut total_vectors = 0usize;
        for (table_name, store) in stores.iter() {
            let store = store.lock();
            let snapshot = store.snapshot();
            let dim = store.dim();
            Self::write_table_section(&mut w, table_name, dim, &snapshot, &store)?;
            total_vectors += snapshot.len();
        }
        w.flush()
            .map_err(|e| PksError::Internal(format!("刷盘失败: {}", e)))?;

        // A64: 备份 entity 定义到 sidecar JSON 文件
        let entity_names = crate::entity::list_entities();
        let entity_defs: Vec<crate::entity::EntityDef> = entity_names
            .iter()
            .filter_map(|name| crate::entity::get_entity(name).map(|e| e.clone()))
            .collect();
        let entity_path = format!("{}.entities.json", path_str);
        if let Ok(json) = serde_json::to_string(&entity_defs) {
            let _ = std::fs::write(&entity_path, json);
        }
        tracing::info!(count = entity_defs.len(), "Entity 定义已加入备份 (A64)");

        // A64: 备份 KV 行数据到 sidecar 二进制文件
        let kv_path = format!("{}.kv.bin", path_str);
        let mut total_kv_rows = 0u64;
        if let Ok(kv_file) = std::fs::File::create(&kv_path) {
            let mut kw = std::io::BufWriter::new(kv_file);
            let write_res: PksResult<()> = (|| {
                kw.write_all(&(entity_names.len() as u32).to_le_bytes())?;
                for table_name in &entity_names {
                    let rows = self.storage.scan(table_name)?;
                    let name_bytes = table_name.as_bytes();
                    kw.write_all(&(name_bytes.len() as u32).to_le_bytes())?;
                    kw.write_all(name_bytes)?;
                    kw.write_all(&(rows.len() as u32).to_le_bytes())?;
                    for row in &rows {
                        let row_bytes = crate::storage::bitcask_backend::serialize::serialize_row(
                            row, table_name,
                        );
                        kw.write_all(&row.key.to_le_bytes())?;
                        kw.write_all(&(row_bytes.len() as u32).to_le_bytes())?;
                        kw.write_all(&row_bytes)?;
                    }
                    total_kv_rows += rows.len() as u64;
                }
                kw.flush()?;
                Ok(())
            })();
            if let Err(e) = write_res {
                tracing::warn!(error = %e, "A64: KV 行数据备份写入失败");
            }
            tracing::info!(rows = total_kv_rows, "KV 行数据已加入备份 (A64)");
        }

        Ok(DsqpResponse::ok(
            "backup",
            &req.table,
            vec![HashMap::from([
                ("tables".into(), json!(stores.len())),
                ("vectors".into(), json!(total_vectors)),
                ("path".into(), json!(path_str)),
                ("entities".into(), json!(entity_defs.len())),
                ("kv_rows".into(), json!(total_kv_rows)),
            ])],
            Some(stores.len() as u64),
        ))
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

        let file = std::fs::File::open(path)
            .map_err(|e| PksError::Internal(format!("打开备份文件失败: {}", e)))?;
        let mut r = std::io::BufReader::new(file);

        // A64: 恢复 entity 定义（从 sidecar JSON 文件）
        let entity_path = format!("{}.entities.json", path_str);
        if let Ok(json) = std::fs::read_to_string(&entity_path) {
            if let Ok(defs) = serde_json::from_str::<Vec<crate::entity::EntityDef>>(&json) {
                let restored_count = defs.len();
                for def in defs {
                    crate::entity::register_entity(def);
                }
                tracing::info!(count = restored_count, "Entity 定义已恢复 (A64)");
            }
        }

        // A64: 恢复 KV 行数据（从 sidecar 二进制文件）
        let kv_path = format!("{}.kv.bin", path_str);
        let mut total_kv_restored = 0u64;
        if let Ok(kv_file) = std::fs::File::open(&kv_path) {
            let mut kr = std::io::BufReader::new(kv_file);
            let mut buf4 = [0u8; 4];
            let mut buf8 = [0u8; 8];
            let restore_res: PksResult<()> = (|| {
                kr.read_exact(&mut buf4).map_err(Self::io_err)?;
                let num_kv_tables = u32::from_le_bytes(buf4) as usize;
                for _ in 0..num_kv_tables {
                    kr.read_exact(&mut buf4).map_err(Self::io_err)?;
                    let name_len = u32::from_le_bytes(buf4) as usize;
                    let mut name_buf = vec![0u8; name_len];
                    kr.read_exact(&mut name_buf).map_err(Self::io_err)?;
                    let table_name = String::from_utf8(name_buf)
                        .map_err(|e| PksError::Internal(format!("表名解码失败: {}", e)))?;
                    kr.read_exact(&mut buf4).map_err(Self::io_err)?;
                    let num_rows = u32::from_le_bytes(buf4) as usize;
                    for _ in 0..num_rows {
                        kr.read_exact(&mut buf8).map_err(Self::io_err)?;
                        let key = i64::from_le_bytes(buf8);
                        kr.read_exact(&mut buf4).map_err(Self::io_err)?;
                        let row_len = u32::from_le_bytes(buf4) as usize;
                        let mut row_bytes = vec![0u8; row_len];
                        kr.read_exact(&mut row_bytes).map_err(Self::io_err)?;
                        if let Some(row) =
                            crate::storage::bitcask_backend::serialize::deserialize_row(
                                &row_bytes,
                                &table_name,
                            )
                        {
                            let values: Vec<crate::storage::pks_backend::CompactValue> =
                                row.values.into_vec();
                            self.storage
                                .insert_binary(&table_name, key, &values)?;
                            total_kv_restored += 1;
                        }
                    }
                }
                Ok(())
            })();
            if let Err(e) = restore_res {
                tracing::warn!(error = %e, "A64: KV 行数据恢复失败");
            }
            tracing::info!(rows = total_kv_restored, "KV 行数据已恢复 (A64)");
        }

        // 读取头部
        let mut magic = [0u8; 4];
        r.read_exact(&mut magic).map_err(Self::io_err)?;
        if &magic != b"PKSB" {
            return Err(PksError::Internal("无效的备份文件格式".into()));
        }
        let mut buf4 = [0u8; 4];
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let _version = u32::from_le_bytes(buf4);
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

        Ok(DsqpResponse::ok(
            "restore",
            &req.table,
            vec![HashMap::from([
                ("tables".into(), json!(num_tables)),
                ("vectors".into(), json!(total_restored)),
                ("kv_rows".into(), json!(total_kv_restored)),
            ])],
            Some(num_tables as u64),
        ))
    }

    /// 读取单个表的二进制数据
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

    fn io_err(e: std::io::Error) -> PksError {
        PksError::Internal(format!("IO 错误: {}", e))
    }
}
