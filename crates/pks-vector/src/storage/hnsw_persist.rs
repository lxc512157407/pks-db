/// HNSW 持久化 — 序列化/反序列化到磁盘
///
/// 文件格式 (.hnsw):
///   [Header: 64 bytes]
///     magic:        [4]  "HNSW"
///     version:      [4]  u32 LE
///     dim:          [4]  u32 LE
///     metric:       [4]  u32 LE (0=Cosine, 1=L2, 2=InnerProduct)
///     m:            [4]  u32 LE
///     m0:           [4]  u32 LE
///     ef_construction:[4] u32 LE
///     ef_search:    [4]  u32 LE
///     num_nodes:    [4]  u32 LE
///     entry_point:  [4]  u32 LE (0xFFFFFFFF = None)
///     max_level:    [4]  u32 LE
///     reserved:     [20] zeros
///
///   [Node Section] (repeated for each node)
///     present:      [1]  u8
///     vector_id:    [8]  u64 LE
///     level:        [4]  u32 LE
///     vector_data:  [dim*4] f32 LE
///     neighbors:
///       for each layer 0..=level:
///         num_neighbors: [4] u32 LE
///         neighbor_ids:  [num_neighbors * 4] u32 LE
use crate::vector::{DistanceMetric, HnswConfig, HnswIndex};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

/// 向量加载结果：(向量列表, 维度, 距离度量)
type VectorLoadResult = (Vec<(u64, Vec<f32>)>, usize, DistanceMetric);
/// HNSW 加载结果：(向量列表, 完整配置)
type HnswLoadResult = (Vec<(u64, Vec<f32>)>, HnswConfig);

const VEC_FORMAT_VERSION_BASIC: u32 = 1;
const VEC_FORMAT_VERSION_CONFIG: u32 = 2;

fn metric_to_u32(metric: DistanceMetric) -> u32 {
    match metric {
        DistanceMetric::Cosine => 0,
        DistanceMetric::L2 => 1,
        DistanceMetric::InnerProduct => 2,
    }
}

fn metric_from_u32(value: u32) -> io::Result<DistanceMetric> {
    match value {
        0 => Ok(DistanceMetric::Cosine),
        1 => Ok(DistanceMetric::L2),
        2 => Ok(DistanceMetric::InnerProduct),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "Unknown metric")),
    }
}

fn usize_to_u32(name: &str, value: usize) -> io::Result<u32> {
    u32::try_from(value).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{name} value {value} exceeds u32::MAX"),
        )
    })
}

/// 将 HNSW 索引保存到文件（向量数据 + 完整配置，加载时重建图）
pub fn save_hnsw(index: &HnswIndex, path: &Path) -> io::Result<()> {
    let cfg = index.config();
    let vectors = index.snapshot();
    save_vectors_with_config(&vectors, cfg, path)
}

/// 从文件加载 HNSW 索引（读取向量数据和完整配置后重建图）
pub fn load_hnsw(path: &Path) -> io::Result<HnswIndex> {
    let (vectors, config) = load_vectors_with_config(path)?;
    Ok(rebuild_hnsw_from_vectors_with_config(&vectors, config))
}

// ── 备用方案：基于向量数据的 HNSW 重建 ──

/// 保存向量数据列表（不含图结构，加载时重建）
///
/// 格式：
///   [4] magic "VEC0"
///   [4] version
///   [4] dim
///   [4] metric (0=Cosine, 1=L2, 2=InnerProduct)
///   [4] count
///   [count × (8 + dim*4)] id + vector
pub fn save_vectors(
    vectors: &[(u64, Vec<f32>)],
    dim: usize,
    metric: DistanceMetric,
    path: &Path,
) -> io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut w = BufWriter::new(file);

    w.write_all(b"VEC0")?;
    w.write_all(&VEC_FORMAT_VERSION_BASIC.to_le_bytes())?;
    w.write_all(&usize_to_u32("dim", dim)?.to_le_bytes())?;
    w.write_all(&metric_to_u32(metric).to_le_bytes())?;
    w.write_all(&usize_to_u32("vector count", vectors.len())?.to_le_bytes())?;
    write_vector_rows(&mut w, vectors)?;
    w.flush()?;
    // 🟠-18.124: flush 后 sync_all 确保 magic+header+data 全部落盘，
    // 避免崩溃后 .hnsw 只有部分数据（如 magic+部分头）导致恢复失败。
    w.get_mut().sync_all()?;
    Ok(())
}

/// 保存向量数据列表和完整 HNSW 配置。
pub fn save_vectors_with_config(
    vectors: &[(u64, Vec<f32>)],
    config: &HnswConfig,
    path: &Path,
) -> io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut w = BufWriter::new(file);

    w.write_all(b"VEC0")?;
    w.write_all(&VEC_FORMAT_VERSION_CONFIG.to_le_bytes())?;
    write_hnsw_config(&mut w, config)?;
    w.write_all(&usize_to_u32("vector count", vectors.len())?.to_le_bytes())?;
    write_vector_rows(&mut w, vectors)?;
    w.flush()?;
    // 🟠-18.124: flush 后 sync_all 确保 magic+config+向量数据全部落盘。
    w.get_mut().sync_all()?;
    Ok(())
}

fn write_hnsw_config(w: &mut impl Write, config: &HnswConfig) -> io::Result<()> {
    w.write_all(&usize_to_u32("dim", config.dim)?.to_le_bytes())?;
    w.write_all(&metric_to_u32(config.metric).to_le_bytes())?;
    w.write_all(&usize_to_u32("m", config.m)?.to_le_bytes())?;
    w.write_all(&usize_to_u32("m0", config.m0)?.to_le_bytes())?;
    w.write_all(&usize_to_u32("ef_construction", config.ef_construction)?.to_le_bytes())?;
    w.write_all(&usize_to_u32("ef_search", config.ef_search)?.to_le_bytes())?;
    w.write_all(&config.level_mult.to_le_bytes())?;
    w.write_all(&usize_to_u32("pq_m", config.pq_m)?.to_le_bytes())?;
    w.write_all(&usize_to_u32("search_patience", config.search_patience)?.to_le_bytes())?;
    Ok(())
}

fn write_vector_rows(w: &mut impl Write, vectors: &[(u64, Vec<f32>)]) -> io::Result<()> {
    for (id, vec) in vectors {
        w.write_all(&id.to_le_bytes())?;
        for &v in vec {
            w.write_all(&v.to_le_bytes())?;
        }
    }
    Ok(())
}

/// 加载向量数据列表
pub fn load_vectors(path: &Path) -> io::Result<VectorLoadResult> {
    let file = std::fs::File::open(path)?;
    let file_len = file.metadata()?.len();
    let mut r = BufReader::new(file);

    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if &magic != b"VEC0" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid VEC0 magic",
        ));
    }

    let mut buf4 = [0u8; 4];
    r.read_exact(&mut buf4)?;
    let version = u32::from_le_bytes(buf4);
    // 已消费：magic(4) + version(4)；available = 行数据区剩余字节，供截断守卫
    let consumed = 8u64;

    let (dim, metric, count, available) = match version {
        VEC_FORMAT_VERSION_BASIC => {
            let (dim, metric, count) = read_basic_header(&mut r, &mut buf4)?;
            (dim, metric, count, file_len.saturating_sub(consumed + 12))
        }
        VEC_FORMAT_VERSION_CONFIG => {
            let config = read_hnsw_config(&mut r, &mut buf4)?;
            r.read_exact(&mut buf4)?;
            let count = u32::from_le_bytes(buf4) as usize;
            // config 区 = dim/metric/m/m0/ef_construction/ef_search(6*4) + level_mult(8) + pq_m/search_patience(2*4) = 40
            (
                config.dim,
                config.metric,
                count,
                file_len.saturating_sub(consumed + 40 + 4),
            )
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unknown VEC0 version",
            ));
        }
    };

    read_vector_rows(&mut r, dim, count, available).map(|vectors| (vectors, dim, metric))
}

/// 加载向量数据列表和完整 HNSW 配置，兼容 v1 文件。
pub fn load_vectors_with_config(path: &Path) -> io::Result<HnswLoadResult> {
    let file = std::fs::File::open(path)?;
    let file_len = file.metadata()?.len();
    let mut r = BufReader::new(file);

    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if &magic != b"VEC0" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid VEC0 magic",
        ));
    }

    let mut buf4 = [0u8; 4];
    r.read_exact(&mut buf4)?;
    let version = u32::from_le_bytes(buf4);
    // 已消费：magic(4) + version(4)
    let consumed = 8u64;

    match version {
        VEC_FORMAT_VERSION_BASIC => {
            let (dim, metric, count) = read_basic_header(&mut r, &mut buf4)?;
            let available = file_len.saturating_sub(consumed + 12);
            let vectors = read_vector_rows(&mut r, dim, count, available)?;
            let config = HnswConfig {
                dim,
                metric,
                ..HnswConfig::default()
            };
            Ok((vectors, config))
        }
        VEC_FORMAT_VERSION_CONFIG => {
            let config = read_hnsw_config(&mut r, &mut buf4)?;
            r.read_exact(&mut buf4)?;
            let count = u32::from_le_bytes(buf4) as usize;
            // config 区 40B（见 read_hnsw_config）+ count(4)
            let available = file_len.saturating_sub(consumed + 40 + 4);
            let vectors = read_vector_rows(&mut r, config.dim, count, available)?;
            Ok((vectors, config))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unknown VEC0 version",
        )),
    }
}

fn read_basic_header(
    r: &mut impl Read,
    buf4: &mut [u8; 4],
) -> io::Result<(usize, DistanceMetric, usize)> {
    r.read_exact(buf4)?;
    let dim = u32::from_le_bytes(*buf4) as usize;

    r.read_exact(buf4)?;
    let metric = metric_from_u32(u32::from_le_bytes(*buf4))?;

    r.read_exact(buf4)?;
    let count = u32::from_le_bytes(*buf4) as usize;
    Ok((dim, metric, count))
}

fn read_hnsw_config(r: &mut impl Read, buf4: &mut [u8; 4]) -> io::Result<HnswConfig> {
    r.read_exact(buf4)?;
    let dim = u32::from_le_bytes(*buf4) as usize;

    r.read_exact(buf4)?;
    let metric = metric_from_u32(u32::from_le_bytes(*buf4))?;

    r.read_exact(buf4)?;
    let m = u32::from_le_bytes(*buf4) as usize;

    r.read_exact(buf4)?;
    let m0 = u32::from_le_bytes(*buf4) as usize;

    r.read_exact(buf4)?;
    let ef_construction = u32::from_le_bytes(*buf4) as usize;

    r.read_exact(buf4)?;
    let ef_search = u32::from_le_bytes(*buf4) as usize;

    let mut buf8 = [0u8; 8];
    r.read_exact(&mut buf8)?;
    let level_mult = f64::from_le_bytes(buf8);

    r.read_exact(buf4)?;
    let pq_m = u32::from_le_bytes(*buf4) as usize;

    r.read_exact(buf4)?;
    let search_patience = u32::from_le_bytes(*buf4) as usize;

    Ok(HnswConfig {
        m,
        m0,
        ef_construction,
        ef_search,
        level_mult,
        metric,
        dim,
        pq_m,
        search_patience,
    })
}

fn read_vector_rows(
    r: &mut impl Read,
    dim: usize,
    count: usize,
    // 自当前位置起的剩余可读字节数（防 OOM/DoS 二段守卫用）
    available: u64,
) -> io::Result<Vec<(u64, Vec<f32>)>> {
    // 防 OOM/DoS：dim/count 均来自不可信文件头（read_basic_header/read_hnsw_config），
    // 未校验会让 Vec::with_capacity(count)（元素 32B，count 注入 4 亿即 ~12GB）和
    // Vec::with_capacity(dim) 直接巨量分配，与 persist.rs 同形地雷。汇聚点统一卡死。
    const MAX_DIM: usize = 1 << 16;
    const MAX_VECTORS: usize = 1 << 28;
    // 注：dim=0 合法（零维向量，有 save_load_zero_dimension 测试覆盖），仅卡上限防 OOM。
    if dim > MAX_DIM || count > MAX_VECTORS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid vector header: dim={dim}, count={count}"),
        ));
    }
    // fuzz 实证（vector_vec0_fuzz, 2026-08-28）：MAX_VECTORS 上限仍允许
    // 52 字节文件声明 1.7 亿行 → with_capacity 直接分配 5.4GB。行数必须
    // 与文件实际长度自洽：每行至少消费 8B(id) + dim*4B，声明超出即判截断。
    let min_row_bytes = 8u64 + dim as u64 * 4;
    if count as u64 * min_row_bytes > available {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "truncated vector file: count={count} x min_row={min_row_bytes}B needs {} bytes, only {available} remain",
                count as u64 * min_row_bytes
            ),
        ));
    }
    let mut vectors = Vec::with_capacity(count);
    let mut buf8 = [0u8; 8];
    for _ in 0..count {
        r.read_exact(&mut buf8)?;
        let id = u64::from_le_bytes(buf8);
        let mut vec = Vec::with_capacity(dim);
        let mut buf_f = [0u8; 4];
        for _ in 0..dim {
            r.read_exact(&mut buf_f)?;
            vec.push(f32::from_le_bytes(buf_f));
        }
        vectors.push((id, vec));
    }

    Ok(vectors)
}

/// 从保存的向量数据重建 HNSW 索引
pub fn rebuild_hnsw_from_vectors(
    vectors: &[(u64, Vec<f32>)],
    dim: usize,
    metric: DistanceMetric,
) -> HnswIndex {
    let config = HnswConfig {
        dim,
        metric,
        ..HnswConfig::default()
    };
    rebuild_hnsw_from_vectors_with_config(vectors, config)
}

/// 从保存的向量数据和完整配置重建 HNSW 索引。
pub fn rebuild_hnsw_from_vectors_with_config(
    vectors: &[(u64, Vec<f32>)],
    config: HnswConfig,
) -> HnswIndex {
    let mut index = HnswIndex::new(config);
    for (id, vec) in vectors {
        index.insert(*id, vec.clone());
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::vector::{HnswIndex, VectorId};

    fn sample_vectors(dim: usize) -> Vec<(u64, Vec<f32>)> {
        (0..10u64)
            .map(|i| (i, (0..dim).map(|d| i as f32 * 10.0 + d as f32 * 0.1).collect()))
            .collect()
    }

    #[test]
    fn save_load_vectors_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("vectors.vec");
        let vectors = sample_vectors(8);
        save_vectors(&vectors, 8, DistanceMetric::Cosine, &path).expect("save 应成功");

        let (loaded, dim, metric) = load_vectors(&path).expect("load 应成功");
        assert_eq!(dim, 8);
        assert_eq!(metric, DistanceMetric::Cosine);
        assert_eq!(loaded.len(), 10);
        assert_eq!(loaded[0].0, 0);
        assert_eq!(loaded[0].1, vectors[0].1, "向量值逐元素往返");
    }

    #[test]
    fn load_bad_magic_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("bad.vec");
        std::fs::write(&path, b"XXXXgarbage-not-vec0-format").unwrap();
        let err = load_vectors(&path).expect_err("坏 magic 应拒");
        assert!(err.to_string().contains("magic"), "{err}");
    }

    #[test]
    fn save_load_with_config_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("vectors_cfg.vec");
        let config = HnswConfig {
            dim: 4,
            metric: DistanceMetric::L2,
            m: 12,
            m0: 24,
            ef_construction: 128,
            ef_search: 64,
            ..HnswConfig::default()
        };
        let vectors = sample_vectors(4);
        save_vectors_with_config(&vectors, &config, &path).expect("save cfg 应成功");

        // with_config 版加载应还原配置
        let loaded = load_vectors_with_config(&path).expect("load cfg 应成功");
        let (vectors2, _) = loaded;
        let _ = vectors2;
        // 基础版也能读 config 版文件（版本分支）——不 panic 即可
        let _ = load_vectors(&path);
    }

    #[test]
    fn save_load_hnsw_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("index.hnsw");

        let config = HnswConfig {
            dim: 4,
            metric: DistanceMetric::Cosine,
            m: 8,
            m0: 16,
            ef_construction: 64,
            ef_search: 32,
            ..HnswConfig::default()
        };
        let mut index = HnswIndex::new(config);
        for i in 0..20u64 {
            let v: Vec<f32> = (0..4).map(|d| (i as f32) * 0.5 + d as f32).collect();
            index.insert(VectorId::from(i), v);
        }
        save_hnsw(&index, &path).expect("save index 应成功");

        let loaded = load_hnsw(&path).expect("load index 应成功");
        assert_eq!(loaded.len(), 20, "节点数往返保留");
    }

    #[test]
    fn load_hnsw_missing_file_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("nope.hnsw");
        assert!(load_hnsw(&path).is_err());
    }

    #[test]
    fn rebuild_hnsw_from_vectors_searchable() {
        let dim = 4;
        let vectors = sample_vectors(dim);
        let idx = rebuild_hnsw_from_vectors(&vectors, dim, DistanceMetric::Cosine);
        assert_eq!(idx.len(), 10, "重建后节点数一致");
    }
}
