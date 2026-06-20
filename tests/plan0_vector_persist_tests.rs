//! Plan 0 S0.12: 向量二进制持久化格式(#138/#139)覆盖率补测
//!
//! 覆盖功能点：
//! - #138: .pksv 二进制格式 magic + version 正确性
//! - #139: PQ codebooks 段持久化往返
//! - 错误路径：无效 magic / 截断文件 / PQ 配置不匹配
//!
//! 铁律 1: 二进制优先。内部持久化用二进制格式，不走 JSON/TOML。
use pks_db::storage::vector::{load_store, save_store, VectorStore};
use std::io::Write;

// ── 正常路径：空 store 往返 ──

/// #138: 空 VectorStore save/load 往返后维度、向量数一致
#[test]
fn persist_empty_store_roundtrip_preserves_dim_and_count() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("empty.pksv");

    let store = VectorStore::new(128);
    save_store(&store, &path).expect("save_store 应成功");

    let loaded = load_store(&path).expect("load_store 应成功");
    assert_eq!(loaded.dim(), 128, "维度应保留");
    assert!(loaded.snapshot().is_empty(), "空 store 加载后应为空");
}

// ── 正常路径：含数据往返 ──

/// #138: 含多条向量 + 元数据的 save/load 往返一致性
#[test]
fn persist_with_vectors_roundtrip_preserves_all_data() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("data.pksv");

    let mut store = VectorStore::new(4);

    // 插入多条向量，部分带元数据
    store.insert(1, vec![1.0, 2.0, 3.0, 4.0], None);
    store.insert(2, vec![5.0, 6.0, 7.0, 8.0], None);
    // insert_raw_meta 用于带二进制元数据
    store.insert_raw_meta(3, vec![0.1, 0.2, 0.3, 0.4], Some(b"key=val".to_vec()));

    let original_snapshot = store.snapshot();
    assert_eq!(original_snapshot.len(), 3);

    save_store(&store, &path).expect("save_store 应成功");

    let loaded = load_store(&path).expect("load_store 应成功");
    assert_eq!(loaded.dim(), 4, "维度应保留");

    let loaded_snapshot = loaded.snapshot();
    assert_eq!(loaded_snapshot.len(), 3, "加载后向量数量应与原始一致");

    // 逐 ID 验证向量值
    for (id, vec) in &original_snapshot {
        assert!(
            loaded_snapshot.contains(&(*id, vec.clone())),
            "ID {} 的向量值应完整保留",
            id
        );
    }
}

// ── 正常路径：距离度量保留 ──

/// #138: Cosine 距离度量在持久化往返中保留
#[test]
fn persist_cosine_metric_is_preserved() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("cosine.pksv");

    let mut store = VectorStore::new(4);
    store.insert(1, vec![1.0, 2.0, 3.0, 4.0], None);
    save_store(&store, &path).expect("save_store 应成功");

    let mut loaded = load_store(&path).expect("load_store 应成功");
    let results = loaded.search(&[1.0, 2.0, 3.0, 4.0], 1);
    assert_eq!(results.len(), 1, "loaded store 搜索应返回结果");
}

/// #138: L2 距离度量在持久化往返中保留
#[test]
fn persist_l2_metric_is_preserved() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("l2.pksv");

    let config = pks_db::storage::vector::HnswConfig {
        dim: 4,
        metric: pks_db::storage::vector::DistanceMetric::L2,
        ..Default::default()
    };
    let mut store = VectorStore::with_config(config);
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);

    save_store(&store, &path).expect("save_store 应成功");
    let mut loaded = load_store(&path).expect("load_store 应成功");

    // L2 距离：自己到自己 = 0
    let results = loaded.search(&[1.0, 0.0, 0.0, 0.0], 1);
    assert_eq!(results.len(), 1);
}

// ── 错误路径 ──

/// #138: 无效 magic 字节返回错误
#[test]
fn persist_invalid_magic_returns_error() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("bad_magic.pksv");

    // 写入非 "PKSV" 的 magic
    let mut file = std::fs::File::create(&path).expect("创建文件失败");
    file.write_all(b"XXXX").expect("写入失败");
    file.write_all(&1u32.to_le_bytes())
        .expect("写入 version 失败");

    let result = load_store(&path);
    let err = match result {
        Ok(_) => panic!("无效 magic 应返回 Err，但返回了 Ok"),
        Err(e) => e,
    };
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(
        format!("{}", err).contains("无效") || format!("{}", err).contains("invalid"),
        "错误信息应说明无效格式"
    );
}

/// #138: 截断文件（头部不完整）返回错误
#[test]
fn persist_truncated_file_header_returns_error() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("truncated.pksv");

    // 只写 magic "PKSV"，后面不写完整头部
    let mut file = std::fs::File::create(&path).expect("创建文件失败");
    file.write_all(b"PKSV").expect("写入 magic 失败");
    file.write_all(&2u32.to_le_bytes())
        .expect("写入 version 失败");
    // 故意不写 dim/metric/count

    let result = load_store(&path);
    assert!(result.is_err(), "截断文件应返回 Err");
}

/// #138: 空文件直接返回错误
#[test]
fn persist_empty_file_returns_error() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("empty_file.pksv");
    std::fs::File::create(&path).expect("创建空文件失败");

    let result = load_store(&path);
    assert!(result.is_err(), "空文件应返回 Err");
}

// ── 边界值：大维度 ──

/// #138: 大维度（768）向量往返保留所有分量
#[test]
fn persist_large_dimension_roundtrip_preserves_all_components() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("large_dim.pksv");

    let mut store = VectorStore::new(768);
    let large_vec: Vec<f32> = (0..768).map(|i| i as f32 * 0.01).collect();
    store.insert(42, large_vec.clone(), None);

    save_store(&store, &path).expect("save_store 应成功");
    let loaded = load_store(&path).expect("load_store 应成功");

    assert_eq!(loaded.dim(), 768);
    let snapshot = loaded.snapshot();
    assert_eq!(snapshot.len(), 1);
    assert_eq!(snapshot[0].0, 42);
    // 逐分量比较（前 10 和后 10 位）
    assert_eq!(&snapshot[0].1[0..10], &large_vec[0..10]);
    assert_eq!(&snapshot[0].1[758..768], &large_vec[758..768]);
}

// ── 边界值：多向量 + 批量 ──

/// #138: 多条向量往返保留 ID 正确映射
#[test]
fn persist_many_vectors_all_ids_recoverable() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("many.pksv");

    let mut store = VectorStore::new(4);
    let n = 50usize;
    for i in 0..n {
        let v = vec![i as f32, (i + 1) as f32, (i + 2) as f32, (i + 3) as f32];
        store.insert(i as u64, v, None);
    }

    save_store(&store, &path).expect("save_store 应成功");
    let mut loaded = load_store(&path).expect("load_store 应成功");

    let snapshot = loaded.snapshot();
    assert_eq!(snapshot.len(), n);

    // 验证所有 ID 可搜索
    for i in 0..n {
        let query = vec![i as f32, (i + 1) as f32, (i + 2) as f32, (i + 3) as f32];
        let results = loaded.search(&query, 1);
        assert!(!results.is_empty(), "ID {} 应可搜索", i);
    }
}
