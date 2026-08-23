//! 向量持久化覆盖率测试 — save_store / load_store PKSV 格式往返
//!
//! 测试 VectorStore 的 PKSV 二进制持久化全分支覆盖。

use crate::storage::vector::{
    DistanceMetric, HnswConfig, RouterConfig, VectorStore, load_store, save_store,
};
use std::io::Write;

// ─── save_store + load_store roundtrip ────────────────────────────────

/// 空 store 往返
#[test]
fn save_load_empty_store() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("empty.pksv");
    let store = VectorStore::with_config(HnswConfig {
        dim: 3,
        metric: DistanceMetric::L2,
        ..HnswConfig::default()
    });

    let info = save_store(&store, &path).expect("保存空 store 失败");
    assert_eq!(info.vectors_saved, 0);
    assert_eq!(info.path, path);

    let loaded = load_store(&path).expect("加载空 store 失败");
    assert_eq!(loaded.len(), 0);
    assert_eq!(loaded.dim(), 3);
    assert_eq!(loaded.config().metric, DistanceMetric::L2);
}

/// 单个 1 维向量往返
#[test]
fn save_load_single_vector_dim1() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("single.pksv");
    let mut store = VectorStore::with_config(HnswConfig {
        dim: 1,
        metric: DistanceMetric::Cosine,
        ..HnswConfig::default()
    });
    store.insert(42, vec![1.5], None);

    save_store(&store, &path).expect("保存失败");

    let loaded = load_store(&path).expect("加载失败");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded.dim(), 1);
    let snap = loaded.snapshot();
    assert_eq!(snap.len(), 1);
    assert_eq!(snap[0].0, 42);
    assert!((snap[0].1[0] - 1.5).abs() < 1e-6);
}

/// 多个多维度向量往返
#[test]
fn save_load_multiple_vectors_dim4() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("multi.pksv");
    let mut store = VectorStore::with_config(HnswConfig {
        dim: 4,
        metric: DistanceMetric::InnerProduct,
        ..HnswConfig::default()
    });
    for i in 0..10u64 {
        store.insert(
            i,
            vec![i as f32, (i * 2) as f32, (i * 3) as f32, (i * 4) as f32],
            None,
        );
    }

    save_store(&store, &path).expect("保存失败");
    let loaded = load_store(&path).expect("加载失败");
    assert_eq!(loaded.len(), 10);
    assert_eq!(loaded.dim(), 4);
    let snap = loaded.snapshot();
    assert_eq!(snap.len(), 10);
}

/// 三种距离度量编码往返
#[test]
fn save_load_all_three_metrics() {
    for metric in [
        DistanceMetric::Cosine,
        DistanceMetric::L2,
        DistanceMetric::InnerProduct,
    ] {
        let tmp = tempfile::tempdir().expect("创建临时目录失败");
        let path = tmp.path().join("metric.pksv");
        let mut store = VectorStore::with_config(HnswConfig {
            dim: 2,
            metric,
            ..HnswConfig::default()
        });
        store.insert(1, vec![1.0, 0.0], None);

        save_store(&store, &path).expect("保存失败");
        let loaded = load_store(&path).expect("加载失败");
        assert_eq!(loaded.config().metric, metric, "{:?} 往返不一致", metric);
    }
}

/// 大维度（128维）往返
#[test]
fn save_load_high_dimension_128() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("dim128.pksv");
    let mut store = VectorStore::with_config(HnswConfig {
        dim: 128,
        metric: DistanceMetric::L2,
        ..HnswConfig::default()
    });
    let v128: Vec<f32> = (0..128).map(|i| i as f32 * 0.1).collect();
    store.insert(100, v128.clone(), None);

    save_store(&store, &path).expect("保存失败");
    let loaded = load_store(&path).expect("加载失败");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded.dim(), 128);
    let snap = loaded.snapshot();
    assert_eq!(snap[0].1, v128);
}

/// 0 维向量往返
#[test]
fn save_load_zero_dimension() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("dim0.pksv");
    let mut store = VectorStore::with_config(HnswConfig {
        dim: 0,
        metric: DistanceMetric::L2,
        ..HnswConfig::default()
    });
    store.insert(1, vec![], None);
    save_store(&store, &path).expect("保存失败");
    let loaded = load_store(&path).expect("加载失败");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded.dim(), 0);
}

/// 含特殊值 f32（零、负、极大、极小）向量往返
#[test]
fn save_load_special_float_values() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("special.pksv");
    let mut store = VectorStore::with_config(HnswConfig {
        dim: 3,
        metric: DistanceMetric::L2,
        ..HnswConfig::default()
    });
    store.insert(1, vec![0.0, -0.0, 0.0], None);
    store.insert(2, vec![f32::MAX, f32::MIN, f32::MIN_POSITIVE], None);

    save_store(&store, &path).expect("保存失败");
    let loaded = load_store(&path).expect("加载失败");
    let snap = loaded.snapshot();
    assert_eq!(snap.len(), 2);
    assert_eq!(snap[0].1[0], 0.0);
    assert_eq!(snap[0].1[1].to_bits(), (-0.0f32).to_bits());
    assert_eq!(snap[1].1[0], f32::MAX);
    assert_eq!(snap[1].1[1], f32::MIN);
}

/// 大量向量往返（100 个）
#[test]
fn save_load_many_vectors_100() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("many.pksv");
    let mut store = VectorStore::with_config(HnswConfig {
        dim: 8,
        metric: DistanceMetric::Cosine,
        ..HnswConfig::default()
    });
    for i in 0..100u64 {
        store.insert(i * 10, vec![i as f32 * 0.5; 8], None);
    }

    save_store(&store, &path).expect("保存失败");
    let loaded = load_store(&path).expect("加载失败");
    assert_eq!(loaded.len(), 100);
    assert_eq!(loaded.dim(), 8);
}

/// 非连续 id 值
#[test]
fn save_load_sparse_ids() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("sparse.pksv");
    let mut store = VectorStore::with_config(HnswConfig {
        dim: 1,
        metric: DistanceMetric::L2,
        ..HnswConfig::default()
    });
    store.insert(0, vec![1.0], None);
    store.insert(u64::MAX, vec![2.0], None);
    store.insert(42, vec![3.0], None);
    store.insert(1u64 << 60, vec![4.0], None);

    save_store(&store, &path).expect("保存失败");
    let loaded = load_store(&path).expect("加载失败");
    assert_eq!(loaded.len(), 4);
}

// ─── metadata 持久化 ──────────────────────────────────────────────────

/// 含 metadata 的向量往返
#[test]
fn save_load_with_metadata() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("meta.pksv");
    let mut store = VectorStore::with_config(HnswConfig {
        dim: 2,
        metric: DistanceMetric::L2,
        ..HnswConfig::default()
    });
    store.insert(1, vec![1.0, 2.0], Some(r#"{"key":"value"}"#.to_string()));
    store.insert(2, vec![3.0, 4.0], None);

    save_store(&store, &path).expect("保存失败");
    let loaded = load_store(&path).expect("加载失败");
    assert_eq!(loaded.len(), 2);
    // metadata 通过 get_metadata 验证
    let meta = loaded.get_metadata(1);
    assert!(meta.is_some(), "含 metadata 的向量应恢复 metadata");
    assert_eq!(meta.unwrap(), r#"{"key":"value"}"#);
}

/// 空 metadata（零长度）往返
#[test]
fn save_load_with_empty_metadata() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("empty_meta.pksv");
    let mut store = VectorStore::with_config(HnswConfig {
        dim: 2,
        metric: DistanceMetric::L2,
        ..HnswConfig::default()
    });
    store.insert(1, vec![1.0, 2.0], Some(r#"{}"#.to_string()));

    save_store(&store, &path).expect("保存失败");
    let loaded = load_store(&path).expect("加载失败");
    assert_eq!(loaded.len(), 1);
}

/// 大 metadata（1KB）往返
#[test]
fn save_load_with_large_metadata() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("large_meta.pksv");
    let mut store = VectorStore::with_config(HnswConfig {
        dim: 2,
        metric: DistanceMetric::L2,
        ..HnswConfig::default()
    });
    let large_meta = format!(r#"{{"data":"{}"}}"#, "X".repeat(1000));
    store.insert(1, vec![1.0, 2.0], Some(large_meta));

    save_store(&store, &path).expect("保存失败");
    let loaded = load_store(&path).expect("加载失败");
    let meta = loaded.get_metadata(1);
    assert!(meta.is_some());
}

// ─── load_store error paths ───────────────────────────────────────────

/// 文件不存在
#[test]
fn load_store_file_not_found() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("nonexistent.pksv");
    let result = load_store(&path);
    match result {
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound),
        Ok(_) => panic!("不存在的文件应返回错误"),
    }
}

/// 空文件
#[test]
fn load_store_empty_file() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("empty.pksv");
    std::fs::write(&path, b"").expect("写入空文件失败");
    let result = load_store(&path);
    match result {
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof),
        Ok(_) => panic!("空文件应返回错误"),
    }
}

/// 错误魔数
#[test]
fn load_store_wrong_magic() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("bad_magic.pksv");
    let mut file = std::fs::File::create(&path).expect("创建文件失败");
    file.write_all(b"XXXX").expect("写入失败");
    file.write_all(&[0u8; 16]).expect("填充失败");
    drop(file);

    let result = load_store(&path);
    match result {
        Err(err) => {
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
            assert!(err.to_string().contains("invalid PKSV"));
        }
        Ok(_) => panic!("错误魔数应返回错误"),
    }
}

/// 文件仅含魔数无其余数据
#[test]
fn load_store_truncated_after_magic() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("trunc_magic.pksv");
    std::fs::write(&path, b"PKSV").expect("写入失败");
    let result = load_store(&path);
    match result {
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof),
        Ok(_) => panic!("截断文件应返回错误"),
    }
}

/// 文件在 header 中部截断
#[test]
fn load_store_truncated_in_header() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("trunc_header.pksv");
    let mut file = std::fs::File::create(&path).expect("创建文件");
    file.write_all(b"PKSV").expect("magic");
    file.write_all(&2u32.to_le_bytes()).expect("version");
    file.write_all(&3u32.to_le_bytes()).expect("dim");
    // 缺 metric → 共 12 bytes
    drop(file);

    let result = load_store(&path);
    match result {
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof),
        Ok(_) => panic!("Header 截断文件应返回错误"),
    }
}

/// 向量数据截断（header 声称有 N 条但数据不足）
#[test]
fn load_store_truncated_vector_data() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("trunc_data.pksv");
    let mut file = std::fs::File::create(&path).expect("创建文件");
    file.write_all(b"PKSV").expect("magic");
    file.write_all(&2u32.to_le_bytes()).expect("version");
    file.write_all(&1u32.to_le_bytes()).expect("dim=1");
    file.write_all(&1u32.to_le_bytes()).expect("metric=L2");
    file.write_all(&5u32.to_le_bytes())
        .expect("count=5（声称 5 条，实际写 0 条）");
    drop(file);

    let result = load_store(&path);
    match result {
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof),
        Ok(_) => panic!("数据截断文件应返回错误"),
    }
}

// ─── 幂等性完整流水线 ────────────────────────────────────────────────

/// save → load → save → load 二次往返一致性
#[test]
fn double_roundtrip_consistency() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let p1 = tmp.path().join("r1.pksv");
    let p2 = tmp.path().join("r2.pksv");

    let mut store = VectorStore::with_config(HnswConfig {
        dim: 2,
        metric: DistanceMetric::L2,
        ..HnswConfig::default()
    });
    store.insert(1, vec![1.0, 2.0], None);
    store.insert(2, vec![3.0, 4.0], None);

    // 第一次往返
    save_store(&store, &p1).expect("save 1");
    let loaded = load_store(&p1).expect("load 1");
    assert_eq!(loaded.len(), 2);

    // 第二次往返
    save_store(&loaded, &p2).expect("save 2");
    let loaded2 = load_store(&p2).expect("load 2");
    assert_eq!(loaded2.len(), 2);
    assert_eq!(loaded2.dim(), 2);

    let snap = loaded2.snapshot();
    assert_eq!(snap.len(), 2);
}

// ─── PQ codebook 持久化（B65: save_store/load_store 含 PQ 段）───────

/// save_store 包含 PQ codebooks → load_store 恢复 PQ
/// 通过 auto_pq_threshold=256 触发 PQ 训练，覆盖 save_store 的 PQCB 写入路径
/// 和 load_pq_section 的 PQCB 恢复路径。
#[test]
fn save_store_with_pq_codebooks_roundtrip() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("pq.pksv");

    let mut store = VectorStore::with_router_config(RouterConfig {
        dim: 64,
        auto_pq_threshold: 256,
        ..Default::default()
    });
    // 插入 256 条向量触发 auto-PQ 训练
    for i in 0..256u64 {
        store.insert(i, vec![(i as f32) * 0.1; 64], None);
    }
    assert_eq!(store.len(), 256);

    let info = save_store(&store, &path).expect("save_store with PQ 失败");
    assert_eq!(info.vectors_saved, 256);

    let loaded = load_store(&path).expect("load_store with PQ 失败");
    assert_eq!(loaded.len(), 256);
    assert_eq!(loaded.dim(), 64);
    let snap = loaded.snapshot();
    assert_eq!(snap.len(), 256);
}

/// save_store with PQ → 二进制文件包含 PQCB 魔数
#[test]
fn saved_pq_file_contains_pqcb_magic() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("pqcb.pksv");

    let mut store = VectorStore::with_router_config(RouterConfig {
        dim: 64,
        auto_pq_threshold: 256,
        ..Default::default()
    });
    for i in 0..256u64 {
        store.insert(i, vec![(i as f32) * 0.1; 64], None);
    }
    save_store(&store, &path).expect("save_store 失败");

    let data = std::fs::read(&path).expect("读取文件失败");
    // 验证文件中包含 "PQCB" 魔数（向量段之后）
    let pqcb_pos = data.windows(4).position(|w| w == b"PQCB");
    assert!(pqcb_pos.is_some(), "PQ 持久化文件应包含 PQCB 段标记");
}

/// save_store 含 metadata + PQ → load 恢复 metadata
#[test]
fn save_store_pq_with_metadata_roundtrip() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("pq_meta.pksv");

    let mut store = VectorStore::with_router_config(RouterConfig {
        dim: 64,
        auto_pq_threshold: 256,
        ..Default::default()
    });
    // 前 255 条无 metadata
    for i in 0..255u64 {
        store.insert(i, vec![(i as f32) * 0.1; 64], None);
    }
    // 第 256 条带 metadata，触发 auto-PQ
    store.insert(255u64, vec![0.5; 64], Some(r#"{"pq":"meta"}"#.to_string()));
    assert_eq!(store.len(), 256);

    save_store(&store, &path).expect("save_store 失败");
    let loaded = load_store(&path).expect("load_store 失败");
    assert_eq!(loaded.len(), 256);
    let meta = loaded.get_metadata(255u64);
    assert_eq!(meta.as_deref(), Some(r#"{"pq":"meta"}"#));
}

/// load_pq_section：version>=2 但无 PQCB 且 pq_m=0 → 正常加载（fallthrough 路径）
#[test]
fn load_pq_section_no_pqcb_without_pq_config() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("no_pq.pksv");

    let mut store = VectorStore::with_config(HnswConfig {
        dim: 3,
        metric: DistanceMetric::L2,
        ..HnswConfig::default()
    });
    store.insert(1, vec![1.0, 2.0, 3.0], None);
    save_store(&store, &path).expect("save 失败");

    // save_store 写入 version=2 + 0x00000000 作为 PQ 段标记（无 PQCB）
    // load_store 的 load_pq_section 应正常跳过（pq_m=0 分支）
    let loaded = load_store(&path).expect("load 失败");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded.dim(), 3);
}
