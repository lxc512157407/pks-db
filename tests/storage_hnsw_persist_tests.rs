#![cfg(feature = "vector-search")]
//! HNSW 持久化覆盖率测试 — save_vectors / load_vectors / rebuild_hnsw_from_vectors
//!
//! 测试 VEC0 二进制格式的序列化/反序列化完整分支覆盖。

use pks_db::storage::hnsw_persist::{
    load_hnsw, load_vectors, rebuild_hnsw_from_vectors, save_hnsw, save_vectors,
};
use pks_db::storage::vector::{DistanceMetric, HnswConfig, HnswIndex};
use std::io::Write;

// ─── save_vectors + load_vectors roundtrip ────────────────────────────

/// 空向量列表往返
#[test]
fn save_load_empty_vectors() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("empty.vec0");
    let vectors: Vec<(u64, Vec<f32>)> = vec![];

    save_vectors(&vectors, 3, DistanceMetric::L2, &path).expect("保存空向量失败");
    let (loaded, dim, metric) = load_vectors(&path).expect("加载空向量失败");

    assert!(loaded.is_empty(), "空向量列表加载后应仍为空");
    assert_eq!(dim, 3, "维度应保持一致");
    assert_eq!(metric, DistanceMetric::L2, "距离度量应保持一致");
}

/// 单个 1 维向量往返
#[test]
fn save_load_single_vector_dim1() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("single.vec0");
    let vectors = vec![(42u64, vec![1.5f32])];

    save_vectors(&vectors, 1, DistanceMetric::Cosine, &path).expect("保存失败");
    let (loaded, dim, metric) = load_vectors(&path).expect("加载失败");

    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].0, 42);
    assert!((loaded[0].1[0] - 1.5f32).abs() < 1e-6);
    assert_eq!(dim, 1);
    assert_eq!(metric, DistanceMetric::Cosine);
}

/// 多个多维度向量往返
#[test]
fn save_load_multiple_vectors_dim4() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("multi.vec0");
    let vectors: Vec<(u64, Vec<f32>)> = (0..10)
        .map(|i| {
            (
                i as u64,
                vec![i as f32, (i * 2) as f32, (i * 3) as f32, (i * 4) as f32],
            )
        })
        .collect();

    save_vectors(&vectors, 4, DistanceMetric::InnerProduct, &path).expect("保存失败");
    let (loaded, dim, metric) = load_vectors(&path).expect("加载失败");

    assert_eq!(loaded.len(), 10);
    assert_eq!(dim, 4);
    assert_eq!(metric, DistanceMetric::InnerProduct);
    for i in 0..10 {
        assert_eq!(loaded[i].0, i as u64, "id 不匹配 at index {}", i);
        assert_eq!(loaded[i].1.len(), 4);
        assert!((loaded[i].1[0] - i as f32).abs() < 1e-6);
        assert!((loaded[i].1[1] - (i * 2) as f32).abs() < 1e-6);
    }
}

/// 三种距离度量编码往返（0=Cosine, 1=L2, 2=InnerProduct）
#[test]
fn save_load_all_three_metrics() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let vectors = vec![(1u64, vec![1.0f32])];

    for (metric, _label) in [
        (DistanceMetric::Cosine, "cosine"),
        (DistanceMetric::L2, "l2"),
        (DistanceMetric::InnerProduct, "inner"),
    ] {
        let path = tmp.path().join(format!("{:?}.vec0", metric));
        save_vectors(&vectors, 1, metric, &path).expect("保存失败");
        let (_loaded, _dim, loaded_metric) = load_vectors(&path).expect("加载失败");
        assert_eq!(loaded_metric, metric, "度量 {:?} 往返不一致", metric);
    }
}

/// 大维度（128维）往返
#[test]
fn save_load_high_dimension_128() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("dim128.vec0");
    let v128: Vec<f32> = (0..128).map(|i| i as f32 * 0.1).collect();
    let vectors = vec![(100u64, v128)];

    save_vectors(&vectors, 128, DistanceMetric::L2, &path).expect("保存失败");
    let (loaded, dim, _metric) = load_vectors(&path).expect("加载失败");

    assert_eq!(dim, 128);
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].0, 100);
    assert_eq!(loaded[0].1.len(), 128);
    for i in 0..128 {
        assert!(
            (loaded[0].1[i] - i as f32 * 0.1).abs() < 1e-6,
            "index {} mismatch",
            i
        );
    }
}

/// 0 维向量往返
#[test]
fn save_load_zero_dimension() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("dim0.vec0");
    let vectors = vec![(1u64, vec![])];
    save_vectors(&vectors, 0, DistanceMetric::L2, &path).expect("保存失败");
    let (loaded, dim, _) = load_vectors(&path).expect("加载失败");
    assert_eq!(dim, 0);
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].0, 1);
    assert!(loaded[0].1.is_empty());
}

/// 含特殊值 f32（零、负、极大、极小）向量往返
#[test]
fn save_load_special_float_values() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("special.vec0");
    let zeros = vec![0.0f32, -0.0f32, 0.0f32];
    let extremes = vec![f32::MAX, f32::MIN, f32::MIN_POSITIVE];
    let vectors = vec![(1u64, zeros), (2u64, extremes)];

    save_vectors(&vectors, 3, DistanceMetric::L2, &path).expect("保存失败");
    let (loaded, _, _) = load_vectors(&path).expect("加载失败");

    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0].0, 1);
    assert_eq!(loaded[0].1[0], 0.0f32);
    assert_eq!(loaded[0].1[1].to_bits(), (-0.0f32).to_bits());
    assert_eq!(loaded[0].1[2], 0.0f32);
    assert_eq!(loaded[1].0, 2);
    assert_eq!(loaded[1].1[0], f32::MAX);
    assert_eq!(loaded[1].1[1], f32::MIN);
    assert_eq!(loaded[1].1[2], f32::MIN_POSITIVE);
}

/// 大量向量往返（100 个）
#[test]
fn save_load_many_vectors_100() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("many.vec0");
    let vectors: Vec<(u64, Vec<f32>)> = (0..100)
        .map(|i| (i as u64 * 10, vec![i as f32 * 0.5; 8]))
        .collect();

    save_vectors(&vectors, 8, DistanceMetric::Cosine, &path).expect("保存失败");
    let (loaded, dim, metric) = load_vectors(&path).expect("加载失败");

    assert_eq!(loaded.len(), 100);
    assert_eq!(dim, 8);
    assert_eq!(metric, DistanceMetric::Cosine);
    for i in 0..100 {
        assert_eq!(loaded[i].0, i as u64 * 10);
    }
}

/// 非连续 id 值
#[test]
fn save_load_sparse_ids() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("sparse.vec0");
    let vectors = vec![
        (0u64, vec![1.0f32]),
        (u64::MAX, vec![2.0f32]),
        (42u64, vec![3.0f32]),
        (1u64 << 60, vec![4.0f32]),
    ];

    save_vectors(&vectors, 1, DistanceMetric::L2, &path).expect("保存失败");
    let (loaded, _, _) = load_vectors(&path).expect("加载失败");

    assert_eq!(loaded.len(), 4);
    assert_eq!(loaded[0].0, 0);
    assert_eq!(loaded[1].0, u64::MAX);
    assert_eq!(loaded[2].0, 42);
    assert_eq!(loaded[3].0, 1u64 << 60);
}

// ─── load_vectors error paths ─────────────────────────────────────────

/// 文件不存在
#[test]
fn load_vectors_file_not_found() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("nonexistent.vec0");
    let result = load_vectors(&path);
    assert!(result.is_err(), "不存在的文件应返回错误");
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::NotFound);
}

/// 空文件
#[test]
fn load_vectors_empty_file() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("empty.vec0");
    std::fs::write(&path, b"").expect("写入空文件失败");
    let result = load_vectors(&path);
    assert!(result.is_err(), "空文件应返回错误");
    assert_eq!(
        result.unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );
}

/// 错误魔数
#[test]
fn load_vectors_wrong_magic() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("bad_magic.vec0");
    // 写入 "XXXX" 替代 "VEC0"
    let mut file = std::fs::File::create(&path).expect("创建文件失败");
    file.write_all(b"XXXX").expect("写入失败");
    // 填充剩余字节使文件 ≥ 20 字节 header
    file.write_all(&[0u8; 16]).expect("填充失败");

    let result = load_vectors(&path);
    assert!(result.is_err(), "错误魔数应返回错误");
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("Invalid VEC0 magic"));
}

/// 文件仅含魔数无其余数据（read_exact version 失败）
#[test]
fn load_vectors_truncated_after_magic() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("trunc_magic.vec0");
    std::fs::write(&path, b"VEC0").expect("写入失败");

    let result = load_vectors(&path);
    assert!(result.is_err(), "截断文件应返回错误");
    assert_eq!(
        result.unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );
}

/// 文件在 header 中部截断（有 magic+version+dim，缺 metric）
#[test]
fn load_vectors_truncated_in_header() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("trunc_header.vec0");
    let mut file = std::fs::File::create(&path).expect("创建文件失败");
    file.write_all(b"VEC0").expect("写入 magic 失败"); // 4 bytes
    file.write_all(&1u32.to_le_bytes()).expect("写入 version"); // +4 = 8
    file.write_all(&3u32.to_le_bytes()).expect("写入 dim"); // +4 = 12
    // 缺 metric + count → 共 12 bytes，read_exact(4) 应失败
    drop(file);

    let result = load_vectors(&path);
    assert!(result.is_err(), "截断 header 应返回错误");
    assert_eq!(
        result.unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );
}

/// 未知距离度量（metric > 2）
#[test]
fn load_vectors_unknown_metric() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("bad_metric.vec0");
    let mut file = std::fs::File::create(&path).expect("创建文件失败");
    file.write_all(b"VEC0").expect("写入 magic");
    file.write_all(&1u32.to_le_bytes()).expect("写入 version");
    file.write_all(&1u32.to_le_bytes()).expect("写入 dim");
    file.write_all(&99u32.to_le_bytes())
        .expect("写入 bad metric");
    file.write_all(&0u32.to_le_bytes()).expect("写入 count=0");
    drop(file);

    let result = load_vectors(&path);
    assert!(result.is_err(), "未知度量应返回错误");
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("Unknown metric"));
}

/// 向量数据截断（header 声称有 count 条，但数据不完整）
#[test]
fn load_vectors_truncated_vector_data() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("trunc_data.vec0");
    let mut file = std::fs::File::create(&path).expect("创建文件失败");
    file.write_all(b"VEC0").expect("写入 magic");
    file.write_all(&1u32.to_le_bytes()).expect("写入 version");
    file.write_all(&3u32.to_le_bytes()).expect("写入 dim=3");
    file.write_all(&1u32.to_le_bytes()).expect("写入 metric=L2");
    file.write_all(&5u32.to_le_bytes())
        .expect("写入 count=5（但只写 1 条数据）");

    // 写入 1 条完整数据 (id=8+3*4=20 bytes) 但声称有 5 条
    file.write_all(&42u64.to_le_bytes()).expect("写入 id");
    file.write_all(&1.0f32.to_le_bytes()).expect("写入 f0");
    file.write_all(&2.0f32.to_le_bytes()).expect("写入 f1");
    file.write_all(&3.0f32.to_le_bytes()).expect("写入 f2");
    drop(file);

    let result = load_vectors(&path);
    assert!(result.is_err(), "截断向量数据应返回错误");
    assert_eq!(
        result.unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );
}

// ─── save_vectors error paths ─────────────────────────────────────────

/// 保存到只读目录（或无效路径）
#[test]
fn save_vectors_invalid_path() {
    let path = std::path::Path::new("Z:\\impossible\\path\\on\\windows.vec0");
    let vectors = vec![(1u64, vec![1.0f32])];
    let result = save_vectors(&vectors, 1, DistanceMetric::L2, path);
    assert!(result.is_err(), "无效路径应返回错误");
}

// ─── rebuild_hnsw_from_vectors ────────────────────────────────────────

/// 从空向量重建 HNSW
#[test]
fn rebuild_hnsw_from_empty_vectors() {
    let vectors: Vec<(u64, Vec<f32>)> = vec![];
    let index = rebuild_hnsw_from_vectors(&vectors, 3, DistanceMetric::L2);
    let cfg = index.config();
    assert_eq!(cfg.dim, 3);
    assert_eq!(cfg.metric, DistanceMetric::L2);
    assert_eq!(index.len(), 0);
}

/// 从单个向量重建 HNSW
#[test]
fn rebuild_hnsw_from_single_vector() {
    let vectors = vec![(1u64, vec![1.0f32, 2.0f32, 3.0f32])];
    let index = rebuild_hnsw_from_vectors(&vectors, 3, DistanceMetric::Cosine);
    assert_eq!(index.len(), 1);
    assert_eq!(index.config().dim, 3);
    assert_eq!(index.config().metric, DistanceMetric::Cosine);
}

/// 从多个向量重建 HNSW（使用不同度量）
#[test]
fn rebuild_hnsw_from_multiple_vectors() {
    let vectors: Vec<(u64, Vec<f32>)> = (0..20).map(|i| (i as u64, vec![i as f32; 4])).collect();
    let index = rebuild_hnsw_from_vectors(&vectors, 4, DistanceMetric::InnerProduct);
    assert_eq!(index.len(), 20);
    assert_eq!(index.config().dim, 4);
    assert_eq!(index.config().metric, DistanceMetric::InnerProduct);
}

/// 从零维向量重建 HNSW
#[test]
fn rebuild_hnsw_from_zero_dim_vectors() {
    let vectors = vec![(1u64, vec![])];
    let index = rebuild_hnsw_from_vectors(&vectors, 0, DistanceMetric::L2);
    assert_eq!(index.len(), 1);
    assert_eq!(index.config().dim, 0);
}

// ─── save → load → rebuild 完整流水线 ────────────────────────────────

/// 完整流水线：save_vectors → load_vectors → rebuild_hnsw_from_vectors
#[test]
fn full_pipeline_save_load_rebuild() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("pipeline.vec0");

    let original: Vec<(u64, Vec<f32>)> = (0..15)
        .map(|i| (i * 100, vec![i as f32 * 0.1; 6]))
        .collect();

    // 1. 保存
    save_vectors(&original, 6, DistanceMetric::Cosine, &path).expect("流水线保存失败");

    // 2. 加载
    let (loaded, dim, metric) = load_vectors(&path).expect("流水线加载失败");
    assert_eq!(loaded.len(), 15);
    assert_eq!(dim, 6);
    assert_eq!(metric, DistanceMetric::Cosine);

    // 3. 重建
    let index = rebuild_hnsw_from_vectors(&loaded, dim, metric);
    assert_eq!(index.len(), 15);
    assert_eq!(index.config().dim, 6);
}

// ─── 确定性 / 幂等性 ──────────────────────────────────────────────────

/// 相同输入产生相同文件
#[test]
fn save_vectors_deterministic() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let p1 = tmp.path().join("a.vec0");
    let p2 = tmp.path().join("b.vec0");
    let vectors = vec![(1u64, vec![0.5f32, 1.5f32])];

    save_vectors(&vectors, 2, DistanceMetric::L2, &p1).expect("save a");
    save_vectors(&vectors, 2, DistanceMetric::L2, &p2).expect("save b");

    let b1 = std::fs::read(&p1).expect("read a");
    let b2 = std::fs::read(&p2).expect("read b");
    assert_eq!(b1, b2, "相同输入应产生相同字节");
}

/// load_vectors 重复加载相同文件结果一致
#[test]
fn load_vectors_idempotent() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("idem.vec0");
    let vectors = vec![(42u64, vec![7.0f32; 3])];
    save_vectors(&vectors, 3, DistanceMetric::L2, &path).expect("保存失败");

    let (a, da, ma) = load_vectors(&path).expect("load 1");
    let (b, db, mb) = load_vectors(&path).expect("load 2");

    assert_eq!(a.len(), b.len());
    assert_eq!(da, db);
    assert_eq!(ma, mb);
    assert_eq!(a[0].0, b[0].0);
    assert_eq!(a[0].1, b[0].1);
}

// ─── save_hnsw / load_hnsw（HnswIndex 级别持久化） ────────────────────

/// save_hnsw → load_hnsw 往返：插入数据后保存，加载恢复
#[test]
fn save_hnsw_load_hnsw_roundtrip() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("test.hnsw");

    let config = HnswConfig {
        dim: 4,
        ..HnswConfig::default()
    };
    let mut index = HnswIndex::new(config);
    index.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    index.insert(2, vec![0.0, 1.0, 0.0, 0.0]);

    save_hnsw(&index, &path).expect("save_hnsw 失败");

    let restored = load_hnsw(&path).expect("load_hnsw 失败");
    let snap = restored.snapshot();
    assert_eq!(snap.len(), 2);
}

/// save_hnsw 空索引
#[test]
fn save_hnsw_empty_index() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("empty.hnsw");

    let config = HnswConfig {
        dim: 3,
        ..HnswConfig::default()
    };
    let index = HnswIndex::new(config);
    save_hnsw(&index, &path).expect("空索引保存失败");

    let restored = load_hnsw(&path).expect("空索引加载失败");
    assert!(restored.snapshot().is_empty());
}

/// save_hnsw 单条向量
#[test]
fn save_hnsw_single_vector() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("single.hnsw");

    let config = HnswConfig {
        dim: 2,
        metric: DistanceMetric::Cosine,
        ..HnswConfig::default()
    };
    let mut index = HnswIndex::new(config);
    index.insert(99, vec![0.5, 0.5]);

    save_hnsw(&index, &path).expect("保存失败");

    let restored = load_hnsw(&path).expect("加载失败");
    assert_eq!(restored.config().metric, DistanceMetric::Cosine);
    assert_eq!(restored.snapshot().len(), 1);
}

/// save_hnsw 多种度量
#[test]
fn save_hnsw_all_three_metrics() {
    for metric in [
        DistanceMetric::Cosine,
        DistanceMetric::L2,
        DistanceMetric::InnerProduct,
    ] {
        let tmp = tempfile::tempdir().expect("临时目录");
        let path = tmp.path().join("metric.hnsw");
        let config = HnswConfig {
            dim: 4,
            metric,
            ..HnswConfig::default()
        };
        let mut index = HnswIndex::new(config);
        index.insert(1, vec![1.0; 4]);
        save_hnsw(&index, &path).expect("save");
        let restored = load_hnsw(&path).expect("load");
        assert_eq!(restored.config().metric, metric);
    }
}

/// load_hnsw 文件不存在
#[test]
fn load_hnsw_file_not_found() {
    let result = load_hnsw(std::path::Path::new("__nonexistent_hnsw_file__.hnsw"));
    assert!(result.is_err());
}

/// save_hnsw → load_hnsw 往返后数据正确性
#[test]
fn save_hnsw_load_hnsw_data_integrity() {
    let tmp = tempfile::tempdir().expect("临时目录");
    let path = tmp.path().join("data.hnsw");

    let config = HnswConfig {
        dim: 3,
        metric: DistanceMetric::L2,
        ..HnswConfig::default()
    };
    let mut index = HnswIndex::new(config);
    let vectors: Vec<(u64, Vec<f32>)> = (0..5).map(|i| (i, vec![i as f32; 3])).collect();
    for (id, v) in &vectors {
        index.insert(*id, v.clone());
    }
    save_hnsw(&index, &path).expect("save");

    let restored = load_hnsw(&path).expect("load");
    let snap = restored.snapshot();
    assert_eq!(snap.len(), 5);
    // 所有 ID 恢复
    for (id, _) in &vectors {
        assert!(snap.iter().any(|(rid, _)| rid == id), "ID {} 丢失", id);
    }
}

/// save_hnsw 高维度
#[test]
fn save_hnsw_high_dimension() {
    let tmp = tempfile::tempdir().expect("临时目录");
    let path = tmp.path().join("hd.hnsw");
    let config = HnswConfig {
        dim: 128,
        ..HnswConfig::default()
    };
    let mut index = HnswIndex::new(config);
    index.insert(1, vec![0.1; 128]);
    save_hnsw(&index, &path).expect("save");
    let restored = load_hnsw(&path).expect("load");
    assert_eq!(restored.config().dim, 128);
    assert_eq!(restored.snapshot().len(), 1);
}
