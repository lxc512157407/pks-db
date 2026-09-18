//! 向量索引持久化模块
//!
//! 在 VectorStore 上挂载持久化路径，flush 时自动保存，
//! open 时自动加载。备份格式为二进制（铁律一：二进制优先）。
//!
//! 文件格式 (.pksv)：
//!   [4] magic "PKSV"
//!   [4] version u32 LE
//!   [4] dim u32 LE
//!   [4] metric u32 LE (0=Cosine, 1=L2, 2=InnerProduct)
//!   [4] num_vectors u32 LE
//!   [向量段 × num_vectors]
//!     [8] id u64 LE
//!     [dim*4] vector f32 LE
//!     [4] meta_len u32 LE (0 = 无元数据)
//!     [meta_len] 二进制 KV 元数据
//!   [PQ 段]（B65: 可选，version >= 2 时支持）
//!     [4] section_magic "PQCB"（无 PQ 时写 0x00000000）
//!     [4] pq_m u32 LE（子空间数）
//!     [子空间 × pq_m]
//!       [4] num_centroids u32 LE（通常 256）
//!       [4] sub_dim u32 LE（子空间维度）
//!       [num_centroids * sub_dim * 4] centroid f32 LE

use super::hnsw::HnswConfig;
use super::store::VectorStore;
use crate::vector::DistanceMetric;
use std::io::Write;
use std::path::{Path, PathBuf};

/// 向量存储持久化结果
pub struct PersistInfo {
    pub vectors_saved: usize,
    pub path: PathBuf,
}

/// 将 VectorStore 持久化到文件
///
/// B65: 同时保存 PQ codebooks，加载后无需重新训练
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
    w.write_all(&2u32.to_le_bytes())?; // version 2：含 PQ 段
    w.write_all(&(dim as u32).to_le_bytes())?;
    w.write_all(&metric_code.to_le_bytes())?;
    w.write_all(&(snapshot.len() as u32).to_le_bytes())?;

    // 向量段
    for (id, vec) in &snapshot {
        w.write_all(&id.to_le_bytes())?;
        for &v in vec {
            w.write_all(&v.to_le_bytes())?;
        }
        let meta_raw = store.get_metadata_raw(*id);
        if let Some(raw) = meta_raw {
            w.write_all(&(raw.len() as u32).to_le_bytes())?;
            w.write_all(raw)?;
        } else {
            w.write_all(&0u32.to_le_bytes())?;
        }
    }

    // B65: PQ codebooks 段
    let pq_codebooks = store.router.hnsw.pq_codebooks.as_ref();
    if let Some(codebooks) = pq_codebooks {
        w.write_all(b"PQCB")?;
        let pq_m = codebooks.len() as u32;
        w.write_all(&pq_m.to_le_bytes())?;
        for sub_codebook in codebooks {
            let num_centroids = sub_codebook.len() as u32;
            let sub_dim = sub_codebook.first().map_or(0, |c| c.len()) as u32;
            w.write_all(&num_centroids.to_le_bytes())?;
            w.write_all(&sub_dim.to_le_bytes())?;
            for centroid in sub_codebook {
                for &v in centroid {
                    w.write_all(&v.to_le_bytes())?;
                }
            }
        }
    } else {
        // 无 PQ 数据，写零标记
        w.write_all(&0u32.to_le_bytes())?;
    }

    w.flush()?;
    // 落盘保证：flush 后 sync_all 确保 .pksv 全部落盘，断电不留 0 字节/半写文件。
    // sync_all 自 crate 诞生（de85cc54）即在，从未缺失；本行上方旧注释曾引用
    // 不存在的 commit b78f59c7（git cat-file 验伪），2026-09-18 审计定性时更正。
    w.get_ref().sync_all()?;

    Ok(PersistInfo {
        vectors_saved: snapshot.len(),
        path: path.to_path_buf(),
    })
}

/// 从文件加载 VectorStore
///
/// B65: 自动恢复 PQ codebooks，无需调用方重新训练
pub fn load_store(path: &Path) -> std::io::Result<VectorStore> {
    let file = std::fs::File::open(path)?;
    let mut r = std::io::BufReader::new(file);

    let (version, dim, metric, count) = load_header(&mut r)?;

    let config = HnswConfig {
        dim,
        metric,
        ..HnswConfig::default()
    };
    let mut store = VectorStore::with_config(config);

    let mut buf4 = [0u8; 4];
    let mut buf8 = [0u8; 8];
    let mut buf_f = [0u8; 4];
    load_vectors(
        &mut r, &mut store, dim, count, &mut buf8, &mut buf_f, &mut buf4,
    )?;

    // B65: 恢复 PQ codebooks（version >= 2 时存在 PQ 段）
    if version >= 2 {
        load_pq_section(&mut r, &mut store, path, &mut buf4, &mut buf_f)?;
    }

    Ok(store)
}

/// 加载 PKSV 文件头：magic + version + dim + metric + count
fn load_header<R: std::io::Read>(
    r: &mut R,
) -> std::io::Result<(u32, usize, DistanceMetric, usize)> {
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if &magic != b"PKSV" {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid PKSV file format",
        ));
    }

    let mut buf4 = [0u8; 4];
    r.read_exact(&mut buf4)?;
    let version = u32::from_le_bytes(buf4);
    r.read_exact(&mut buf4)?;
    let dim = u32::from_le_bytes(buf4) as usize;
    // 防 OOM/DoS：dim 来自不可信文件，未校验会让 load_vectors 内 Vec::with_capacity(dim)
    // 分配 ~16GB（f32×4B×u32::MAX），与已修的 PQ 段同形地雷。
    const MAX_DIM: usize = 1 << 16; // 65536 维，远超真实向量维度（dim=0 合法，零维向量）
    if dim > MAX_DIM {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid vector dimension: dim={dim}"),
        ));
    }
    r.read_exact(&mut buf4)?;
    let metric = match u32::from_le_bytes(buf4) {
        1 => DistanceMetric::L2,
        2 => DistanceMetric::InnerProduct,
        _ => DistanceMetric::Cosine,
    };
    r.read_exact(&mut buf4)?;
    let count = u32::from_le_bytes(buf4) as usize;
    // 防 DoS/CPU 放大：count 驱动向量循环，畸形大值靠 read_exact EOF 兜底不单次 OOM，
    // 但会造成可观空转；加上限早拒绝。
    const MAX_VECTORS: usize = 1 << 28; // ~2.68 亿，远超单文件真实向量数
    if count > MAX_VECTORS {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("vector count too large: count={count}"),
        ));
    }

    Ok((version, dim, metric, count))
}

/// 加载所有向量：id + vector data + metadata
fn load_vectors<R: std::io::Read>(
    r: &mut R,
    store: &mut VectorStore,
    dim: usize,
    count: usize,
    buf8: &mut [u8; 8],
    buf_f: &mut [u8; 4],
    buf4: &mut [u8; 4],
) -> std::io::Result<()> {
    for _ in 0..count {
        r.read_exact(buf8)?;
        let id = u64::from_le_bytes(*buf8);
        let mut vec = Vec::with_capacity(dim);
        for _ in 0..dim {
            r.read_exact(buf_f)?;
            vec.push(f32::from_le_bytes(*buf_f));
        }
        r.read_exact(buf4)?;
        let meta_len = u32::from_le_bytes(*buf4) as usize;
        // 防 OOM/DoS：meta_len 来自不可信文件，未校验会让 vec![0u8; meta_len] 每向量注入 ~4GB。
        const MAX_META_LEN: usize = 1 << 24; // 16MB metadata，远超单向量真实元数据
        if meta_len > MAX_META_LEN {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("vector metadata too long: meta_len={meta_len}"),
            ));
        }
        let meta_raw = if meta_len > 0 {
            let mut buf = vec![0u8; meta_len];
            r.read_exact(&mut buf)?;
            Some(buf)
        } else {
            None
        };
        store.insert_raw_meta(id, vec, meta_raw);
    }
    Ok(())
}

/// 加载 PQ codebooks 段（version >= 2）
fn load_pq_section<R: std::io::Read>(
    r: &mut R,
    store: &mut VectorStore,
    path: &Path,
    buf4: &mut [u8; 4],
    buf_f: &mut [u8; 4],
) -> std::io::Result<()> {
    let mut section_magic = [0u8; 4];
    // M52: PQ 段标记必须可读，不可静默跳过
    r.read_exact(&mut section_magic).map_err(|e| {
        tracing::error!(
            path = %path.display(),
            error = %e,
            "PKSV version >= 2 but PQ segment marker unreadable; file may be corrupted or truncated"
        );
        e
    })?;
    if &section_magic == b"PQCB" {
        r.read_exact(buf4)?;
        let pq_m = u32::from_le_bytes(*buf4) as usize;
        // 防 OOM/DoS：pq_m/num_centroids/sub_dim 均来自不可信文件，未校验会让 with_capacity
        // 分配巨量内存（codebooks 元素 Vec<Vec<f32>>=24B，pq_m 被注入 2509363672 时即 ~60GB，
        // 曾导致测试进程 STATUS_STACK_BUFFER_OVERRUN 崩溃、甚至间接触发系统蓝屏）。
        const MAX_PQ_ARRAY: usize = 1 << 20; // 1M 上限，远超真实 PQ 规模（pq_m≤64、centroid≤4K）
        let cfg_pq_m = store.config().pq_m;
        // 🔴-18.51 修复：原逻辑 `cfg_pq_m == 0 || pq_m != cfg_pq_m` 在 load_store 场景
        // 永远成立（config 用 HnswConfig::default()，pq_m=0），导致 PQ codebook 死路径。
        // 现改为：仅当配置显式启用 PQ 且与文件不匹配时才拒绝；
        // 配置未启用 PQ（pq_m=0）但文件有 PQ 数据时，正常加载恢复 codebooks。
        if cfg_pq_m > 0 && pq_m != cfg_pq_m {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("PQ codebook count mismatch: file={pq_m}, config={cfg_pq_m}"),
            ));
        }
        let mut codebooks = Vec::with_capacity(pq_m);
        for _ in 0..pq_m {
            r.read_exact(buf4)?;
            let num_centroids = u32::from_le_bytes(*buf4) as usize;
            if num_centroids > MAX_PQ_ARRAY {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("PQ num_centroids too large: {num_centroids}"),
                ));
            }
            r.read_exact(buf4)?;
            let sub_dim = u32::from_le_bytes(*buf4) as usize;
            if sub_dim == 0 || sub_dim > MAX_PQ_ARRAY {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("PQ sub_dim invalid: {sub_dim}"),
                ));
            }
            let mut sub_codebook = Vec::with_capacity(num_centroids);
            for _ in 0..num_centroids {
                let mut centroid = vec![0.0f32; sub_dim];
                for val in centroid.iter_mut() {
                    r.read_exact(buf_f)?;
                    *val = f32::from_le_bytes(*buf_f);
                }
                sub_codebook.push(centroid);
            }
            codebooks.push(sub_codebook);
        }
        // 恢复 PQ codebooks 到 HNSW 索引
        store.router.hnsw.pq_codebooks = Some(codebooks);
        // 重新编码所有已加载向量的 PQ 码
        store.router.hnsw.reencode_all_pq();
    } else if store.config().pq_m > 0 {
        // M52: PQ 已启用但文件中无 PQ 段，返回加载错误
        tracing::error!(
            path = %path.display(),
            pq_m = store.config().pq_m,
            "index config enables PQ, but the file has no PQ segment data"
        );
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "index config enables PQ, but the file has no PQ segment data",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 23：persist.rs 首覆盖——.pksv 二进制格式往返/损坏容错/PQ 段标记。

    use super::*;

    fn tmp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "pksv-{}-{}.pksv",
            std::process::id(),
            tag
        ))
    }

    fn seeded() -> VectorStore {
        let mut s = VectorStore::new(4);
        s.insert(1, vec![1.0, 0.0, 0.0, 0.0], Some(r#"{"k":"v1"}"#.into()));
        s.insert(2, vec![0.0, 1.0, 0.0, 0.0], None);
        s.insert(3, vec![0.0, 0.0, 1.0, 1.0], Some(r#"{"k":"v3"}"#.into()));
        s
    }

    #[test]
    fn save_load_roundtrip_vectors_and_meta() {
        let path = tmp_path("roundtrip");
        let store = seeded();
        let info = save_store(&store, &path).unwrap();
        assert_eq!(info.vectors_saved, 3);
        assert!(path.exists());

        let loaded = load_store(&path).unwrap();
        assert_eq!(loaded.dim(), 4);
        assert_eq!(loaded.len(), 3);
        // 元数据往返
        assert_eq!(loaded.get_metadata(1).as_deref(), Some(r#"{"k":"v1"}"#));
        assert_eq!(loaded.get_metadata(2), None);
        assert_eq!(loaded.get_metadata(3).as_deref(), Some(r#"{"k":"v3"}"#));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn search_after_roundtrip_still_exact() {
        let path = tmp_path("search");
        let store = seeded();
        save_store(&store, &path).unwrap();
        let mut loaded = load_store(&path).unwrap();
        let hits = loaded.search(&[1.0, 0.0, 0.0, 0.0], 1);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].id, 1, "加载后最近邻仍精确");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_rejects_bad_magic() {
        let path = tmp_path("badmagic");
        let mut store = seeded();
        save_store(&store, &path).unwrap();
        drop(store);
        // 篡改 magic
        let mut data = std::fs::read(&path).unwrap();
        data[0] = b'X';
        std::fs::write(&path, &data).unwrap();
        assert!(load_store(&path).is_err(), "坏 magic 拒载");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_rejects_truncated_file() {
        let path = tmp_path("trunc");
        let mut store = seeded();
        save_store(&store, &path).unwrap();
        drop(store);
        let data = std::fs::read(&path).unwrap();
        std::fs::write(&path, &data[..data.len() / 2]).unwrap();
        assert!(load_store(&path).is_err(), "截断文件拒载");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn save_empty_store_roundtrip() {
        let path = tmp_path("empty");
        let store = VectorStore::new(8);
        let info = save_store(&store, &path).unwrap();
        assert_eq!(info.vectors_saved, 0);
        let loaded = load_store(&path).unwrap();
        assert_eq!(loaded.len(), 0);
        assert_eq!(loaded.dim(), 8);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_missing_file_io_error() {
        let r = load_store(Path::new("Z:/no/such/file.pksv"));
        assert!(r.is_err(), "缺文件报 IO 错");
    }
}
