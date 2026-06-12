/// 向量索引持久化模块
///
/// 在 VectorStore 上挂载持久化路径，flush 时自动保存，
/// open 时自动加载。备份格式为二进制（铁律一：二进制优先）。
///
/// 文件格式 (.pksv)：
///   [4] magic "PKSV"
///   [4] version u32 LE
///   [4] dim u32 LE
///   [4] metric u32 LE (0=Cosine, 1=L2, 2=InnerProduct)
///   [4] num_vectors u32 LE
///   [向量段 × num_vectors]
///     [8] id u64 LE
///     [dim*4] vector f32 LE
///     [4] meta_len u32 LE (0 = 无元数据)
///     [meta_len] 二进制 KV 元数据

use super::hnsw::{HnswConfig, VectorId};
use super::store::VectorStore;
use crate::storage::vector::DistanceMetric;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// 向量存储持久化结果
pub struct PersistInfo {
    pub vectors_saved: usize,
    pub path: PathBuf,
}

/// 将 VectorStore 持久化到文件
pub fn save_store(store: &VectorStore, path: &Path) -> std::io::Result<PersistInfo> {
    let snapshot = store.snapshot();
    let dim = store.dim();
    let cfg = store.config();
    let metric_code = match cfg.metric {
        DistanceMetric::Cosine => 0u32,
        DistanceMetric::L2 => 1u32,
        DistanceMetric::InnerProduct => 2u32,
    };

    let file = std::fs::File::create(path)?;
    let mut w = std::io::BufWriter::new(file);

    // 头部
    w.write_all(b"PKSV")?;
    w.write_all(&1u32.to_le_bytes())?;
    w.write_all(&(dim as u32).to_le_bytes())?;
    w.write_all(&metric_code.to_le_bytes())?;
    w.write_all(&(snapshot.len() as u32).to_le_bytes())?;

    // 向量段
    for (id, vec) in &snapshot {
        w.write_all(&id.to_le_bytes())?;
        for &v in vec {
            w.write_all(&v.to_le_bytes())?;
        }
        // 二进制元数据
        let meta_raw = store.get_metadata_raw(*id);
        if let Some(raw) = meta_raw {
            w.write_all(&(raw.len() as u32).to_le_bytes())?;
            w.write_all(raw)?;
        } else {
            w.write_all(&0u32.to_le_bytes())?;
        }
    }
    w.flush()?;

    Ok(PersistInfo {
        vectors_saved: snapshot.len(),
        path: path.to_path_buf(),
    })
}

/// 从文件加载 VectorStore
pub fn load_store(path: &Path) -> std::io::Result<VectorStore> {
    let file = std::fs::File::open(path)?;
    let mut r = std::io::BufReader::new(file);

    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if &magic != b"PKSV" {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "无效的 PKSV 文件格式",
        ));
    }

    let mut buf4 = [0u8; 4];
    r.read_exact(&mut buf4)?;
    let _version = u32::from_le_bytes(buf4);
    r.read_exact(&mut buf4)?;
    let dim = u32::from_le_bytes(buf4) as usize;
    r.read_exact(&mut buf4)?;
    let metric = match u32::from_le_bytes(buf4) {
        1 => DistanceMetric::L2,
        2 => DistanceMetric::InnerProduct,
        _ => DistanceMetric::Cosine,
    };
    r.read_exact(&mut buf4)?;
    let count = u32::from_le_bytes(buf4) as usize;

    let config = HnswConfig {
        dim,
        metric,
        ..HnswConfig::default()
    };
    let mut store = VectorStore::with_config(config);

    let mut buf8 = [0u8; 8];
    let mut buf_f = [0u8; 4];
    for _ in 0..count {
        r.read_exact(&mut buf8)?;
        let id = u64::from_le_bytes(buf8);
        let mut vec = Vec::with_capacity(dim);
        for _ in 0..dim {
            r.read_exact(&mut buf_f)?;
            vec.push(f32::from_le_bytes(buf_f));
        }
        r.read_exact(&mut buf4)?;
        let meta_len = u32::from_le_bytes(buf4) as usize;
        let meta_raw = if meta_len > 0 {
            let mut buf = vec![0u8; meta_len];
            r.read_exact(&mut buf)?;
            Some(buf)
        } else {
            None
        };
        store.insert_raw_meta(id, vec, meta_raw);
    }

    Ok(store)
}
