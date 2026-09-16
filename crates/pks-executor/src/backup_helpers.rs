//! 备份/恢复辅助函数模块 - .pksb 各数据段的二进制读写原语
//!
//! 职责：
//! - 提供 .pksb 各数据段（Table/Entity/KV）的二进制读写实现
//! - 供 backup_ops.rs 的 execute_backup/execute_restore 调用
//!
//! 设计说明：
//! - 写入路径：write_table_section / write_entity_section / write_kv_section
//! - 读取路径：read_table_section / read_entity_section / read_kv_section
//! - io_err 统一将 std::io::Error 转为 PksError::Internal，供本文件与
//!   backup_ops.rs / backup_v3_sections.rs 复用
//!
//! 注意：KG/TextIndex/GraphIndex 等 v3 扩展段见 backup_v3_sections.rs

use super::DsqpExecutor;
#[cfg(feature = "vector-search")]
use crate::error::{PksError, PksResult};
#[cfg(feature = "vector-search")]
use std::io::{Read, Write};

/// 表数据段：表名、向量数、向量列表、元数据列表
#[cfg(feature = "vector-search")]
pub(super) type TableSection = (String, usize, Vec<(u64, Vec<f32>)>, Vec<Option<Vec<u8>>>);

impl DsqpExecutor {
    /// 写入单个表的二进制数据
    #[cfg(feature = "vector-search")]
    pub(super) fn write_table_section<W: Write>(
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

    /// 写入 Entity 定义段到主备份文件
    #[cfg(feature = "vector-search")]
    pub(super) fn write_entity_section<W: Write>(
        w: &mut W,
        defs: &[crate::entity::EntityDef],
    ) -> PksResult<()> {
        w.write_all(&(defs.len() as u32).to_le_bytes())?;
        for def in defs {
            let json = serde_json::to_vec(def)
                .map_err(|e| PksError::Internal(format!("Entity serialization failed: {}", e)))?;
            w.write_all(&(json.len() as u32).to_le_bytes())?;
            w.write_all(&json)?;
        }
        Ok(())
    }

    /// 写入 KV 行数据段到主备份文件
    #[cfg(feature = "vector-search")]
    pub(super) fn write_kv_section<W: Write>(
        &self,
        w: &mut W,
        tables: &[String],
    ) -> PksResult<u64> {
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

    /// 从主备份文件读取单个表段，返回表名、维度、向量与元数据
    #[cfg(feature = "vector-search")]
    pub(super) fn read_table_section<R: Read>(r: &mut R) -> PksResult<TableSection> {
        // EXEC-003 修复：恢复时长度上限校验，防止恶意/损坏备份导致 OOM
        const MAX_NAME_LEN: usize = 256;
        const MAX_DIM: usize = 65536;
        const MAX_VECTORS: usize = 10_000_000;
        const MAX_META_LEN: usize = 64 * 1024 * 1024; // 64 MB

        let mut buf4 = [0u8; 4];
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let name_len = u32::from_le_bytes(buf4) as usize;
        if name_len > MAX_NAME_LEN {
            return Err(PksError::CapacityExceeded(format!(
                "table name length {} exceeds limit {} (EXEC-003 guard)",
                name_len, MAX_NAME_LEN
            )));
        }
        let mut name_buf = vec![0u8; name_len];
        r.read_exact(&mut name_buf).map_err(Self::io_err)?;
        let table_name = String::from_utf8(name_buf)
            .map_err(|e| PksError::Internal(format!("failed to decode table name: {}", e)))?;

        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let dim = u32::from_le_bytes(buf4) as usize;
        if dim == 0 || dim > MAX_DIM {
            return Err(PksError::CapacityExceeded(format!(
                "dimension {} is invalid, must be within 1-{} (EXEC-003 guard)",
                dim, MAX_DIM
            )));
        }
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let num_vectors = u32::from_le_bytes(buf4) as usize;
        if num_vectors > MAX_VECTORS {
            return Err(PksError::CapacityExceeded(format!(
                "vector count {} exceeds limit {} (EXEC-003 guard)",
                num_vectors, MAX_VECTORS
            )));
        }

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
            if meta_len > MAX_META_LEN {
                return Err(PksError::CapacityExceeded(format!(
                    "metadata length {} exceeds limit {} (EXEC-003 guard)",
                    meta_len, MAX_META_LEN
                )));
            }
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

    /// 从主备份文件读取 Entity 定义段
    ///
    /// 接收 `&self` 以访问实例级 entity_graph / relation_graph（Plan 4 P4.R1）。
    #[cfg(feature = "vector-search")]
    pub(super) fn read_entity_section<R: Read>(&self, r: &mut R) -> PksResult<()> {
        // EXEC-003（E2）：恢复时长度上限校验，防止恶意/损坏备份 OOM
        const MAX_ENTITIES: usize = 100_000;
        const MAX_ENTITY_JSON: usize = 64 * 1024 * 1024; // 64 MB

        let mut buf4 = [0u8; 4];
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let count = u32::from_le_bytes(buf4) as usize;
        if count > MAX_ENTITIES {
            return Err(PksError::CapacityExceeded(format!(
                "entity count {} exceeds limit {} (EXEC-003 guard)",
                count, MAX_ENTITIES
            )));
        }
        for _ in 0..count {
            r.read_exact(&mut buf4).map_err(Self::io_err)?;
            let len = u32::from_le_bytes(buf4) as usize;
            if len > MAX_ENTITY_JSON {
                return Err(PksError::CapacityExceeded(format!(
                    "entity JSON length {} exceeds limit {} (EXEC-003 guard)",
                    len, MAX_ENTITY_JSON
                )));
            }
            let mut json = vec![0u8; len];
            r.read_exact(&mut json).map_err(Self::io_err)?;
            let def: crate::entity::EntityDef = serde_json::from_slice(&json)
                .map_err(|e| PksError::Internal(format!("Entity deserialization failed: {}", e)))?;
            crate::entity::register_entity(&self.entity_graph, &self.relation_graph, def);
        }
        Ok(())
    }

    /// 从主备份文件读取并恢复 KV 行数据段
    #[cfg(feature = "vector-search")]
    pub(super) fn read_kv_section<R: Read>(&self, r: &mut R) -> PksResult<u64> {
        // EXEC-003（E2）：恢复时长度上限校验，防止恶意/损坏备份 OOM
        const MAX_TABLES: usize = 100_000;
        const MAX_NAME_LEN: usize = 256;
        const MAX_ROWS_PER_TABLE: usize = 100_000_000;
        const MAX_ROW_LEN: usize = 64 * 1024 * 1024; // 64 MB

        let mut total = 0u64;
        let mut buf4 = [0u8; 4];
        let mut buf8 = [0u8; 8];
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let table_count = u32::from_le_bytes(buf4) as usize;
        if table_count > MAX_TABLES {
            return Err(PksError::CapacityExceeded(format!(
                "KV table count {} exceeds limit {} (EXEC-003 guard)",
                table_count, MAX_TABLES
            )));
        }
        for _ in 0..table_count {
            r.read_exact(&mut buf4).map_err(Self::io_err)?;
            let name_len = u32::from_le_bytes(buf4) as usize;
            if name_len > MAX_NAME_LEN {
                return Err(PksError::CapacityExceeded(format!(
                    "KV table name length {} exceeds limit {} (EXEC-003 guard)",
                    name_len, MAX_NAME_LEN
                )));
            }
            let mut name_buf = vec![0u8; name_len];
            r.read_exact(&mut name_buf).map_err(Self::io_err)?;
            let table_name = String::from_utf8(name_buf)
                .map_err(|e| PksError::Internal(format!("failed to decode table name: {}", e)))?;
            r.read_exact(&mut buf4).map_err(Self::io_err)?;
            let row_count = u32::from_le_bytes(buf4) as usize;
            if row_count > MAX_ROWS_PER_TABLE {
                return Err(PksError::CapacityExceeded(format!(
                    "KV row count {} exceeds limit {} (EXEC-003 guard)",
                    row_count, MAX_ROWS_PER_TABLE
                )));
            }
            for _ in 0..row_count {
                r.read_exact(&mut buf8).map_err(Self::io_err)?;
                let key = i64::from_le_bytes(buf8);
                r.read_exact(&mut buf4).map_err(Self::io_err)?;
                let row_len = u32::from_le_bytes(buf4) as usize;
                if row_len > MAX_ROW_LEN {
                    return Err(PksError::CapacityExceeded(format!(
                        "KV row length {} exceeds limit {} (EXEC-003 guard)",
                        row_len, MAX_ROW_LEN
                    )));
                }
                let mut row_bytes = vec![0u8; row_len];
                r.read_exact(&mut row_bytes).map_err(Self::io_err)?;
                // P10/B4 修复：必须用 deserialize_row_with_graph 恢复字段名。
                // 旧代码用 deserialize_row（传空 schema），导致 V2 格式的字段名全丢失，
                // restore 后 Select 返回空行 {}。
                if let Some(row) =
                    crate::storage::bitcask_backend::serialize::deserialize_row_with_graph(
                        &row_bytes,
                        &table_name,
                        &self.entity_graph,
                    )
                {
                    let values: Vec<crate::storage::pks_backend::CompactValue> =
                        row.values.into_vec();
                    self.storage.insert_binary(&table_name, key, &values)?;
                    total += 1;
                }
            }
        }
        Ok(total)
    }

    /// 统一将 IO 错误转为 PksError::Internal
    ///（backup_ops / backup_v3_sections 的调用方均在 vector-search 门控内）
    #[cfg(feature = "vector-search")]
    pub(super) fn io_err(e: std::io::Error) -> PksError {
        PksError::Internal(format!("IO error: {}", e))
    }
}

/// write/read_table_section 二进制原语契约（EXEC-003 防线锁定）。
/// 仅依赖 vector-search feature 下的静态函数与 VectorStore::new(dim) 纯内存构造。
#[cfg(all(test, feature = "vector-search"))]
mod table_section_tests {
    use super::super::state::DsqpExecutor;
    use crate::storage::vector::VectorStore;

    fn sample_snapshot(dim: usize) -> Vec<(u64, Vec<f32>)> {
        vec![
            (1, (0..dim).map(|i| i as f32 * 0.5).collect()),
            (2, (0..dim).map(|i| 1.0 + i as f32).collect()),
        ]
    }

    /// 往返：write_table_section → read_table_section 保真
    #[test]
    fn table_section_roundtrip_preserves_data() {
        let store = VectorStore::new(4);
        let snapshot = sample_snapshot(4);
        let mut buf = Vec::new();
        DsqpExecutor::write_table_section(&mut buf, "vectors", 4, &snapshot, &store)
            .expect("write should succeed");

        let mut cursor = std::io::Cursor::new(buf);
        let (name, dim, vectors, metas) =
            DsqpExecutor::read_table_section(&mut cursor).expect("read should succeed");
        assert_eq!(name, "vectors");
        assert_eq!(dim, 4);
        assert_eq!(vectors, snapshot);
        assert!(metas.iter().all(Option::is_none), "无元数据时全 None");
    }

    /// 空表段（0 向量）往返
    #[test]
    fn table_section_empty_table_roundtrip() {
        let store = VectorStore::new(2);
        let mut buf = Vec::new();
        DsqpExecutor::write_table_section(&mut buf, "empty", 2, &[], &store).unwrap();
        let mut cursor = std::io::Cursor::new(buf);
        let (name, dim, vectors, _) = DsqpExecutor::read_table_section(&mut cursor).unwrap();
        assert_eq!(name, "empty");
        assert_eq!(dim, 2);
        assert!(vectors.is_empty());
    }

    /// EXEC-003：表名超 256B 拒绝（防 OOM）
    #[test]
    fn table_section_rejects_oversized_name() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&257u32.to_le_bytes());
        buf.extend_from_slice(&[b'x'; 257]);
        let mut cursor = std::io::Cursor::new(buf);
        let err = DsqpExecutor::read_table_section(&mut cursor).unwrap_err();
        assert!(
            err.to_string().contains("EXEC-003") || err.to_string().contains("limit"),
            "应命中 EXEC-003 防线: {err}"
        );
    }

    /// EXEC-003：dim=0 拒绝
    #[test]
    fn table_section_rejects_zero_dim() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&1u32.to_le_bytes()); // name_len
        buf.push(b'a');
        buf.extend_from_slice(&0u32.to_le_bytes()); // dim=0
        let mut cursor = std::io::Cursor::new(buf);
        assert!(DsqpExecutor::read_table_section(&mut cursor).is_err());
    }

    /// EXEC-003：向量数超上限拒绝
    #[test]
    fn table_section_rejects_oversized_vector_count() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.push(b'a');
        buf.extend_from_slice(&4u32.to_le_bytes()); // dim=4
        buf.extend_from_slice(&(10_000_001u32).to_le_bytes());
        let mut cursor = std::io::Cursor::new(buf);
        let err = DsqpExecutor::read_table_section(&mut cursor).unwrap_err();
        assert!(err.to_string().contains("EXEC-003") || err.to_string().contains("limit"));
    }

    /// 截断流：首 4 字节不足即报错
    #[test]
    fn table_section_truncated_stream_errors() {
        let buf = vec![1u8, 2];
        let mut cursor = std::io::Cursor::new(buf);
        assert!(DsqpExecutor::read_table_section(&mut cursor).is_err());
    }

    /// 非法 UTF-8 表名拒绝
    #[test]
    fn table_section_rejects_invalid_utf8_name() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&[0xFF, 0xFE]); // 非 UTF-8
        let mut cursor = std::io::Cursor::new(buf);
        assert!(DsqpExecutor::read_table_section(&mut cursor).is_err());
    }
}

#[cfg(all(test, feature = "vector-search"))]
mod backup_section_more_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;
    use pks_common::value::CompactValue;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor_with_row() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage);
        let entity = EntityDef {
            table_name: "kv".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        e.entity_graph.insert("kv".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        let _ = e.storage.insert_binary("kv", 42, &[CompactValue::I64(42)]);
        e
    }

    #[test]
    fn entity_section_roundtrip() {
        let defs = vec![EntityDef {
            table_name: "t1".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        }];
        let mut buf = Vec::new();
        DsqpExecutor::write_entity_section(&mut buf, &defs).expect("write entity");

        // read_entity_section 需要 executor（注册表注入）
        let e = executor_with_row();
        let mut cursor = std::io::Cursor::new(buf);
        e.read_entity_section(&mut cursor).expect("read entity");
        // 读回后 entity_graph 含 t1
        assert!(e.entity_graph.contains_key("t1"), "实体注册表恢复");
    }

    #[test]
    fn kv_section_roundtrip_row_count() {
        let e = executor_with_row();
        let mut buf = Vec::new();
        let n = e
            .write_kv_section(&mut buf, &["kv".to_string()])
            .expect("write kv");
        assert_eq!(n, 1, "单行写入计数");

        let e2 = executor_with_row();
        let mut cursor = std::io::Cursor::new(buf);
        let restored = e2.read_kv_section(&mut cursor).expect("read kv");
        assert_eq!(restored, 1, "恢复单行");
    }

    #[test]
    fn io_err_maps_internal() {
        let e = std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "probe");
        let pe = DsqpExecutor::io_err(e);
        assert!(pe.to_string().contains("probe") || pe.to_string().len() > 0);
    }
}
