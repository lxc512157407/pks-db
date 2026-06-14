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
use crate::storage::vector::{DistanceMetric, HnswConfig, HnswIndex};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

/// 向量加载结果：(向量列表, 维度, 距离度量)
type VectorLoadResult = (Vec<(u64, Vec<f32>)>, usize, DistanceMetric);

/// 将 HNSW 索引保存到文件（向量数据 + 配置，加载时重建图）
pub fn save_hnsw(index: &HnswIndex, path: &Path) -> io::Result<()> {
    let cfg = index.config();
    let vectors = index.snapshot();
    save_vectors(&vectors, cfg.dim, cfg.metric, path)
}

/// 从文件加载 HNSW 索引（读取向量数据后重建图）
pub fn load_hnsw(path: &Path) -> io::Result<HnswIndex> {
    let (vectors, dim, metric) = load_vectors(path)?;
    Ok(rebuild_hnsw_from_vectors(&vectors, dim, metric))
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
    w.write_all(&1u32.to_le_bytes())?;
    w.write_all(&(dim as u32).to_le_bytes())?;
    w.write_all(
        &(match metric {
            DistanceMetric::Cosine => 0u32,
            DistanceMetric::L2 => 1u32,
            DistanceMetric::InnerProduct => 2u32,
        })
        .to_le_bytes(),
    )?;
    w.write_all(&(vectors.len() as u32).to_le_bytes())?;

    for (id, vec) in vectors {
        w.write_all(&id.to_le_bytes())?;
        for &v in vec {
            w.write_all(&v.to_le_bytes())?;
        }
    }

    w.flush()?;
    Ok(())
}

/// 加载向量数据列表
pub fn load_vectors(path: &Path) -> io::Result<VectorLoadResult> {
    let file = std::fs::File::open(path)?;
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
    let _version = u32::from_le_bytes(buf4);

    r.read_exact(&mut buf4)?;
    let dim = u32::from_le_bytes(buf4) as usize;

    r.read_exact(&mut buf4)?;
    let metric = match u32::from_le_bytes(buf4) {
        0 => DistanceMetric::Cosine,
        1 => DistanceMetric::L2,
        2 => DistanceMetric::InnerProduct,
        _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "Unknown metric")),
    };

    r.read_exact(&mut buf4)?;
    let count = u32::from_le_bytes(buf4) as usize;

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

    Ok((vectors, dim, metric))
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
    let mut index = HnswIndex::new(config);
    for (id, vec) in vectors {
        index.insert(*id, vec.clone());
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::vector::HnswConfig;
    use tempfile::TempDir;

    #[test]
    fn test_save_load_vectors() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("vectors.vec");

        let vectors = vec![
            (1u64, vec![1.0, 0.0, 0.0, 0.0f32]),
            (2u64, vec![0.0, 1.0, 0.0, 0.0f32]),
            (3u64, vec![0.0, 0.0, 1.0, 0.0f32]),
            (4u64, vec![0.0, 0.0, 0.0, 1.0f32]),
            (5u64, vec![1.0, 1.0, 0.0, 0.0f32]),
        ];

        save_vectors(&vectors, 4, DistanceMetric::Cosine, &path).unwrap();

        let (loaded, dim, metric) = load_vectors(&path).unwrap();
        assert_eq!(dim, 4);
        assert_eq!(metric, DistanceMetric::Cosine);
        assert_eq!(loaded.len(), 5);
        assert_eq!(loaded[0].0, 1);
        assert_eq!(loaded[0].1, vec![1.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn test_rebuild_hnsw() {
        let vectors = vec![
            (1u64, vec![1.0, 0.0, 0.0, 0.0f32]),
            (2u64, vec![0.0, 1.0, 0.0, 0.0f32]),
            (3u64, vec![0.0, 0.0, 1.0, 0.0f32]),
            (4u64, vec![0.0, 0.0, 0.0, 1.0f32]),
            (5u64, vec![1.0, 1.0, 0.0, 0.0f32]),
        ];

        let index = rebuild_hnsw_from_vectors(&vectors, 4, DistanceMetric::Cosine);
        assert_eq!(index.len(), 5);

        let results = index.search(&[1.0, 0.0, 0.0, 0.0], 3);
        assert!(!results.is_empty());
        assert_eq!(results[0].0, 1); // 最近邻是自身
    }

    #[test]
    fn test_save_load_rebuild_roundtrip() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("roundtrip.vec");

        let vectors: Vec<(u64, Vec<f32>)> = (0..50)
            .map(|i| {
                let mut v = vec![0.0f32; 4];
                v[i as usize % 4] = 1.0;
                (i, v)
            })
            .collect();

        save_vectors(&vectors, 4, DistanceMetric::Cosine, &path).unwrap();
        let (loaded, dim, metric) = load_vectors(&path).unwrap();
        let index = rebuild_hnsw_from_vectors(&loaded, dim, metric);

        assert_eq!(index.len(), 50);

        // 搜索应该找到距离最近的向量（[1,0,0,0] 最近的距离应接近0）
        let results = index.search(&[1.0, 0.0, 0.0, 0.0], 5);
        assert!(!results.is_empty());
        assert!(
            results[0].1 < 0.1,
            "closest dist should be near 0, got {}",
            results[0].1
        );
    }
}
