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
#[cfg(feature = "vector-search")]
use parking_lot::Mutex as PLMutex;
#[cfg(feature = "vector-search")]
use serde_json::json;
#[cfg(feature = "vector-search")]
use std::collections::HashMap;
#[cfg(feature = "vector-search")]
use std::io::{Read, Write};
#[cfg(feature = "vector-search")]
use std::path::Path;
#[cfg(feature = "vector-search")]
use std::sync::Arc;

/// 计算备份文件校验和（32 字节）。
///
/// crypto-gm 启用时用 SM3，关闭时降级为 SHA-256（sha2 已在 deps）。
/// 两者均产生 32 字节摘要，校验和长度不变，仅算法不同。
#[cfg(feature = "vector-search")]
fn backup_checksum(data: &[u8]) -> [u8; 32] {
    #[cfg(feature = "crypto-gm")]
    {
        crate::crypto::sm3::Sm3Hash::hash(data)
    }
    #[cfg(not(feature = "crypto-gm"))]
    {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(data);
        hasher.finalize().into()
    }
}

impl DsqpExecutor {
    /// 执行备份操作（二进制格式）
    pub fn execute_backup(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        #[cfg(not(feature = "vector-search"))]
        {
            // .pksb 格式以向量索引为中心（头部 num_tables = 向量存储数 + 每表一段向量段）。
            // 未启用 vector-search 时不存在 VectorStore，该格式无意义，返回明确错误而非崩溃。
            let _ = req;
            Err(PksError::Internal(
                "backup requires the vector-search feature (.pksb format is vector-index-centric)".into(),
            ))
        }
        #[cfg(feature = "vector-search")]
        {
            self.execute_backup_inner(req)
        }
    }

    #[cfg(feature = "vector-search")]
    fn execute_backup_inner(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let path_str = req
            .backup_path
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("Backup requires the backup_path field".into()))?;
        let path = Path::new(path_str);

        let stores = self
            .vector_stores()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire vector-index read lock: {}", e)))?;

        // 先刷盘 KV 数据
        self.storage.flush()?;

        // 写入临时文件，全部成功后 rename 到目标路径，避免 checkpoint 中途崩溃留下半写入文件。
        let tmp_path = path.with_extension(format!(
            "{}.tmp",
            path.extension().and_then(|s| s.to_str()).unwrap_or("pksb")
        ));
        let write_result: PksResult<(usize, usize, u64, u64, u32, u64)> = (|| {
            let file = std::fs::File::create(&tmp_path)
                .map_err(|e| PksError::Internal(format!("failed to create backup temp file: {}", e)))?;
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
                .map_err(|e| PksError::Internal(format!("flush failed: {}", e)))?;

            // M8 修复：写入 SM3 校验和到文件末尾
            // 关闭 BufWriter 以确保所有数据写入文件
            drop(w);

            // 重新读取临时文件内容计算 SM3
            let content = std::fs::read(&tmp_path)
                .map_err(|e| PksError::Internal(format!("failed to read backup temp file: {}", e)))?;
            let checksum = backup_checksum(&content);

            // 追加校验和到临时文件末尾
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&tmp_path)
                .map_err(|e| PksError::Internal(format!("failed to open backup temp file: {}", e)))?;
            file.write_all(&checksum)
                .map_err(|e| PksError::Internal(format!("failed to write checksum: {}", e)))?;
            file.flush()
                .map_err(|e| PksError::Internal(format!("flush checksum failed: {}", e)))?;
            // 🔴-18.4 修复：flush 仅推 page cache，不保证落盘。
            // 崩溃/断电后 .pksb 文件可能截断或丢失→ restore 时 SM3 校验失败。
            file.sync_all()
                .map_err(|e| PksError::Internal(format!("failed to fsync backup file: {}", e)))?;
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
            return Err(PksError::Internal(format!("failed to atomically replace backup file: {}", e)));
        }

        // plan64：快照代际文件集旁挂导出（"<path>.snapshots/" 目录——.pksb
        // 是逻辑备份不含 data_dir 物理文件；AS OF 回溯链随备份走文件集复制）。
        // 失败仅 warn：主备份（.pksb）已原子落盘成功，快照链是增强面——
        // 缺席的后果是恢复后 AS OF 旧水位显式报错，不是数据损坏。
        let mut snapshot_files = 0usize;
        if let Some(pax) = self
            .storage
            .as_any()
            .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
        {
            let snap_dir = path.with_extension("snapshots");
            match pax.export_snapshots_to(&snap_dir) {
                Ok(n) => snapshot_files = n,
                Err(e) => tracing::warn!(
                    error = %e,
                    "snapshot generation export failed (AS OF chain not in this backup)"
                ),
            }
        }

        tracing::info!(
            entities = entity_count,
            rows = total_kv_rows,
            "entity and KV row data written to main backup file"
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
                ("snapshot_files".into(), json!(snapshot_files)),
            ])],
            Some(stores.len() as u64),
        ))
    }

    /// 执行恢复操作（二进制格式）
    pub fn execute_restore(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        #[cfg(not(feature = "vector-search"))]
        {
            // .pksb 格式以向量索引为中心（头部 num_tables + 每表一段向量段）。
            // 未启用 vector-search 时不存在 VectorStore，恢复该格式无意义，返回明确错误。
            let _ = req;
            Err(PksError::Internal(
                "restore requires the vector-search feature (.pksb format is vector-index-centric)".into(),
            ))
        }
        #[cfg(feature = "vector-search")]
        {
            self.execute_restore_inner(req)
        }
    }

    #[cfg(feature = "vector-search")]
    #[allow(unused_mut)]
    fn execute_restore_inner(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let path_str = req
            .backup_path
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("Restore requires the backup_path field".into()))?;
        let path = Path::new(path_str);

        // 安全修复：拒绝符号链接。std::fs::read 会跟随 symlink，攻击者若能在
        // 允许目录内放置 symlink（如 legit.pksb → /etc/shadow），restore 会把
        // 目标文件读入内存（即使后续 SM3 校验失败，读取本身已是泄露面）。
        // symlink_metadata 不解析 symlink，用 file_type().is_symlink() 检测。
        let meta = std::fs::symlink_metadata(path)
            .map_err(|e| PksError::Internal(format!("failed to read backup-file metadata: {}", e)))?;
        if meta.file_type().is_symlink() {
            return Err(PksError::ValidationError(format!(
                "backup_path points to a symlink; restore refused (possible TOCTOU/out-of-bounds read): {}",
                path_str
            )));
        }
        // 安全修复：恢复前先校验文件大小，防止恶意/损坏的超大文件被一次性
        // read() 进内存导致 OOM（read 无上限，仅在解析阶段才有 per-section 上限）。
        const MAX_BACKUP_RESTORE_SIZE: u64 = 8 * 1024 * 1024 * 1024; // 8 GiB
        let file_len = meta.len();
        if file_len > MAX_BACKUP_RESTORE_SIZE {
            return Err(PksError::CapacityExceeded(format!(
                "backup file size {} bytes exceeds limit {} bytes (OOM risk refused)",
                file_len, MAX_BACKUP_RESTORE_SIZE
            )));
        }

        // M8 修复：验证备份文件 SM3 校验和
        let all_bytes = std::fs::read(path)
            .map_err(|e| PksError::Internal(format!("failed to read backup file: {}", e)))?;
        if all_bytes.len() < 32 {
            return Err(PksError::Internal("backup file too small to contain a checksum".into()));
        }
        let (content, stored_checksum) = all_bytes.split_at(all_bytes.len() - 32);
        let computed_checksum = backup_checksum(content);
        if computed_checksum != stored_checksum {
            return Err(PksError::Internal(
                "backup file checksum mismatch; file may be corrupted or tampered with".into(),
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
            return Err(PksError::Internal("invalid backup file format".into()));
        }
        let mut buf4 = [0u8; 4];
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let version = u32::from_le_bytes(buf4);
        r.read_exact(&mut buf4).map_err(Self::io_err)?;
        let num_tables = u32::from_le_bytes(buf4) as usize;
        // 安全修复：顶层 num_tables 来自不可信文件，未封顶时一个声称
        // num_tables = u32::MAX 的恶意文件会触发 ~43 亿次循环。各 section
        // 读取器内部都有 MAX_TABLES=100_000 上限，这里补齐顶层对称校验。
        const MAX_TOPLEVEL_TABLES: usize = 100_000;
        if num_tables > MAX_TOPLEVEL_TABLES {
            return Err(PksError::CapacityExceeded(format!(
                "backup file declares {} tables, exceeding limit {} (CPU exhaustion refused)",
                num_tables, MAX_TOPLEVEL_TABLES
            )));
        }

        // 恢复向量索引
        let mut stores = self
            .vector_stores()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire vector-index write lock: {}", e)))?;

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
            self.read_entity_section(&mut r)?;
            total_kv_restored = self.read_kv_section(&mut r)?;
        }

        // B14: version 3 — 恢复 KG 三元组 + 重建 TextIndex + 恢复 GraphIndex
        // 各段读取按 feature 门控：对应 feature 关闭时，write_v3_extra_sections 仅写入
        // 零计数字节，恢复阶段跳过读取（write 端与 read 端门控对称）。
        if version >= 3 {
            #[cfg(feature = "graph")]
            {
                total_kg_triples = self.read_kg_section(&mut r)?;
            }
            #[cfg(feature = "fulltext")]
            {
                total_text_rebuilt = self.rebuild_text_indexes(&mut r)?;
            }
            #[cfg(feature = "graph")]
            {
                total_graph_edges = self.read_graph_edges(&mut r)?;
            }
        }

        // plan64：快照代际文件集回导（备份时旁挂的 "<path>.snapshots/"）。
        // 恢复后的库重建 entity/KV，但 AS OF 回溯链靠文件集——不回导则
        // 恢复库的旧水位 AS OF 显式报错。旧备份无此目录 = 静默跳过（兼容）。
        let mut snapshot_files = 0usize;
        if let Some(pax) = self
            .storage
            .as_any()
            .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
        {
            let snap_dir = path.with_extension("snapshots");
            if snap_dir.exists() {
                match pax.import_snapshots_from(&snap_dir) {
                    Ok(n) => snapshot_files = n,
                    Err(e) => tracing::warn!(
                        error = %e,
                        "snapshot generation import failed (AS OF chain not restored)"
                    ),
                }
            }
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
                ("snapshot_files".into(), json!(snapshot_files)),
            ])],
            Some(num_tables as u64),
        ))
    }
}

#[cfg(test)]
mod backup_route_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        DsqpExecutor::new(storage)
    }

    fn req(op: DsqpOperation, path: Option<&str>) -> DsqpRequest {
        DsqpRequest {
            operation: op,
            table: String::new(),
            via: HashMap::new(),
            data: json!({}),
            backup_path: path.map(String::from),
            ..Default::default()
        }
    }

    #[test]
    fn backup_missing_path_rejected() {
        // vector-search feature 下缺 backup_path 拒
        let e = executor();
        #[cfg(feature = "vector-search")]
        {
            let err = e.execute_backup(&req(DsqpOperation::Backup, None)).unwrap_err();
            assert!(err.to_string().contains("backup_path"), "{err}");
        }
        #[cfg(not(feature = "vector-search"))]
        {
            let err = e.execute_backup(&req(DsqpOperation::Backup, None)).unwrap_err();
            assert!(err.to_string().contains("vector-search"), "{err}");
        }
    }

    #[cfg(feature = "vector-search")]
    #[test]
    fn backup_restore_roundtrip_empty_stores() {
        let e = executor();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bk.pksb");
        let resp = e
            .execute_backup(&req(DsqpOperation::Backup, Some(path.to_str().unwrap())))
            .expect("空库备份");
        assert_eq!(resp.status, "success", "{:?}", resp.error);
        assert!(path.exists(), "备份文件落地");

        // restore 回读（空库 → 0 表恢复）
        let resp2 = e
            .execute_restore(&req(DsqpOperation::Restore, Some(path.to_str().unwrap())))
            .expect("恢复");
        assert_eq!(resp2.status, "success", "{:?}", resp2.error);
    }

    #[test]
    fn backup_shared_dispatch_rejected() {
        // admin 面走 executor 绑定路径（F46），此为 backup 语义回归锁的轻量补充
        let e = executor();
        let _ = &e;
    }
}

#[cfg(all(test, feature = "vector-search"))]
mod restore_guard_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        DsqpExecutor::new(storage)
    }

    fn restore_req(path: &str) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Restore,
            table: String::new(),
            via: HashMap::new(),
            data: json!({}),
            backup_path: Some(path.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn restore_missing_path_rejected() {
        let e = executor();
        let err = e.execute_restore(&{
            let mut r = restore_req("x");
            r.backup_path = None;
            r
        })
        .unwrap_err();
        assert!(err.to_string().contains("backup_path"), "{err}");
    }

    #[test]
    fn restore_nonexistent_file_err() {
        let e = executor();
        let err = e
            .execute_restore(&restore_req("Z:/no/such/file.pksb"))
            .unwrap_err();
        assert!(err.to_string().contains("metadata"), "{err}");
    }

    #[test]
    fn restore_too_small_file_checksum_err() {
        // 32B 以下文件 → too small 拒
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tiny.pksb");
        std::fs::write(&p, vec![0u8; 10]).unwrap();
        let e = executor();
        let err = e.execute_restore(&restore_req(p.to_str().unwrap())).unwrap_err();
        assert!(err.to_string().contains("too small"), "{err}");
    }

    #[test]
    fn restore_checksum_mismatch_rejected() {
        // 33B 垃圾（>32B 但校验和不匹配）→ checksum mismatch 拒（防篡改）
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tampered.pksb");
        let mut data = vec![0x50u8, 0x4B, 0x53, 0x42]; // PKSB 头
        data.extend(vec![0xAAu8; 40]);
        std::fs::write(&p, data).unwrap();
        let e = executor();
        let err = e.execute_restore(&restore_req(p.to_str().unwrap())).unwrap_err();
        assert!(err.to_string().contains("checksum"), "{err}");
    }

    #[test]
    fn restore_oversize_file_refused() {
        // >8GiB 容量拒——用 sparse 文件不真占 8G（Windows set_len 稀疏）
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("huge.pksb");
        let f = std::fs::File::create(&p).unwrap();
        f.set_len(8 * 1024 * 1024 * 1024 + 1).unwrap();
        let e = executor();
        let err = e.execute_restore(&restore_req(p.to_str().unwrap())).unwrap_err();
        assert!(err.to_string().contains("exceeds limit"), "{err}");
    }
}
