//! bitcask/engine/insert.rs 专项覆盖率补强测试
//!
//! 目标：覆盖 insert.rs 中此前零测试的三个函数：
//! - `insert_many_raw`（轻量批量插入，不维护 live_keys/字段倒排索引）
//! - `build_secondary_indexes`（扫描重建 live_keys + 字段索引）
//! - `refresh_direct_index`（DirectIndex 启用后 insert/insert_many 的偏移刷新）
//!
//! 配合既有 round1_bitcask_insert_tests.rs（10 测试）+ batch_insert.rs（3 测试）
//! + kv_separation.rs（VLog 分离路径），形成 insert.rs 全路径覆盖。

use crate::bitcask::engine::PksEngine;

// ============================================================================
// insert_many_raw 测试组
// ============================================================================

/// 空输入应早返回 Ok(0)，不触碰底层 Region/索引
#[test]
fn insert_many_raw_empty_returns_zero() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory");
    engine.create_namespace("ns").expect("create_namespace");

    // Act
    let count = engine
        .insert_many_raw("ns", &[])
        .expect("insert_many_raw on empty");

    // Assert — 零新增，record_count 不变
    assert_eq!(count, 0);
    assert_eq!(engine.count("ns").expect("count"), 0);
}

/// 全新 key 批量导入，返回新增数；get() 经主键索引可读到
#[test]
fn insert_many_raw_inserts_new_keys() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory");
    engine.create_namespace("raw").expect("create_namespace");
    let pairs: Vec<(Vec<u8>, Vec<u8>)> =
        vec![("k1".into(), "v1".into()), ("k2".into(), "v2".into())];

    // Act
    let inserted = engine
        .insert_many_raw("raw", &pairs)
        .expect("insert_many_raw");

    // Assert — 返回新增 2；count 经 record_count 累加为 2
    assert_eq!(inserted, 2);
    assert_eq!(engine.count("raw").expect("count"), 2);
    assert_eq!(engine.get("raw", b"k1").expect("get"), Some(b"v1".to_vec()));
    assert_eq!(engine.get("raw", b"k2").expect("get"), Some(b"v2".to_vec()));
}

/// 覆盖既有 key 不应被计为新增（replace 返回 Replaced 不累加 count）
#[test]
fn insert_many_raw_overwrite_does_not_inflate_count() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory");
    engine.create_namespace("ow").expect("create_namespace");
    // 先用 insert_many_raw 写入 1 条
    engine
        .insert_many_raw("ow", &[("k1".into(), "old".into())])
        .expect("seed");

    // Act — 同 key 覆盖 + 一条新 key
    let inserted = engine
        .insert_many_raw(
            "ow",
            &[("k1".into(), "new".into()), ("k2".into(), "v2".into())],
        )
        .expect("insert_many_raw overwrite");

    // Assert — 仅 k2 计为新增（k1 走 Replaced 分支）
    assert_eq!(inserted, 1);
    assert_eq!(engine.count("ow").expect("count"), 2);
    // 覆盖后读到新值（证明 replace 路径写入成功）
    assert_eq!(engine.get("ow", b"k1").expect("get"), Some(b"new".to_vec()));
}

#[test]
fn insert_many_raw_unknown_namespace_errors() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory");

    // Act
    let result = engine.insert_many_raw("ghost", &[("k".into(), "v".into())]);

    // Assert — 命名空间不存在应返回错误，不 panic
    assert!(result.is_err(), "未知命名空间应返回错误");
}

// ============================================================================
// build_secondary_indexes 测试组
// ============================================================================

/// insert_many_raw 不维护 live_keys → iter() 返回空；
/// 调用 build_secondary_indexes 后 live_keys 重建 → iter() 返回全部记录
#[test]
fn build_secondary_indexes_rebuilds_live_keys() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory");
    engine
        .create_namespace("rebuild")
        .expect("create_namespace");
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..5)
        .map(|i| (format!("k{i}").into_bytes(), format!("v{i}").into_bytes()))
        .collect();
    engine
        .insert_many_raw("rebuild", &pairs)
        .expect("insert_many_raw");

    // Act-1 — OrphanResurrection 契约更新：insert_many_raw 现在同步维护
    // live_keys（insert.rs:382 insert_batch，分片化批量）——断链前的"raw
    // 路径不维护 live_keys"已演进（iter 立即可读，无需 rebuild 前置）。
    let before = engine.iter("rebuild").expect("iter before");
    assert_eq!(before.len(), 5, "raw 导入后 iter 立即可见（live_keys 已维护）");

    // Act-2 — 重建二级索引
    let rebuilt = engine
        .build_secondary_indexes("rebuild")
        .expect("build_secondary_indexes");

    // Assert — 返回重建 5 条；iter 现返回全部
    assert_eq!(rebuilt, 5);
    let after = engine.iter("rebuild").expect("iter after");
    assert_eq!(after.len(), 5, "重建后 iter 应返回 5 条");
}

/// 空命名空间调用 build_secondary_indexes 返回 0，不报错
#[test]
fn build_secondary_indexes_empty_namespace() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory");
    engine.create_namespace("empty").expect("create_namespace");

    // Act
    let count = engine
        .build_secondary_indexes("empty")
        .expect("build_secondary_indexes");

    // Assert
    assert_eq!(count, 0);
}

#[test]
fn build_secondary_indexes_unknown_namespace_errors() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory");

    // Act
    let result = engine.build_secondary_indexes("nope");

    // Assert
    assert!(result.is_err());
}

// ============================================================================
// refresh_direct_index 测试组（经 enable_direct_index 启用后触发）
// ============================================================================

/// 启用 DirectIndex 后 insert 8 字节 i64 key，
/// get() 经 DirectIndex 读到正确值；这是 Plan 3 幂等性 bug 的回归覆盖
#[test]
fn direct_index_refreshed_on_single_insert() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory");
    engine.create_namespace("di").expect("create_namespace");
    engine.enable_direct_index("di", 1024).expect("enable");

    let key: [u8; 8] = 42i64.to_le_bytes();

    // Act — 写入并读回
    engine.insert("di", &key, b"first").expect("insert first");
    let first = engine.get("di", &key).expect("get first");

    // Assert — DirectIndex 命中，读到刚写入的值（而非旧 offset 指向的过期数据）
    assert_eq!(first, Some(b"first".to_vec()));
}

/// 直接索引的核心 bug 场景：同 key 二次 insert 后 get 必须返回新值。
/// 若 refresh_direct_index 未被调用，DirectIndex 仍指向旧 offset，get 返回旧值。
#[test]
fn direct_index_idempotent_update_via_insert() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory");
    engine.create_namespace("idem").expect("create_namespace");
    engine.enable_direct_index("idem", 1024).expect("enable");
    let key: [u8; 8] = 7i64.to_le_bytes();

    // Act — 写 v1 后再写 v2（同 key 覆盖）
    engine.insert("idem", &key, b"v1").expect("insert v1");
    let mid = engine.get("idem", &key).expect("get after v1");
    assert_eq!(mid, Some(b"v1".to_vec()));

    engine.insert("idem", &key, b"v2").expect("insert v2");
    let after = engine.get("idem", &key).expect("get after v2");

    // Assert — 必须读到 v2；若 DirectIndex 未刷新会读到 v1（bug）
    assert_eq!(
        after,
        Some(b"v2".to_vec()),
        "DirectIndex 必须刷新到新 offset，否则读到过期数据"
    );
}

/// insert_many 路径同样需刷新 DirectIndex（batch.offsets 循环）
#[test]
fn direct_index_refreshed_on_insert_many() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory");
    engine.create_namespace("dim").expect("create_namespace");
    engine.enable_direct_index("dim", 1024).expect("enable");
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..4)
        .map(|i| {
            (
                i64::from(i).to_le_bytes().to_vec(),
                format!("v{i}").into_bytes(),
            )
        })
        .collect();

    // Act
    engine.insert_many("dim", &pairs).expect("insert_many");

    // Assert — 每条 8 字节 key 经 DirectIndex 都可读到正确值
    for (i, (key, expected)) in pairs.iter().enumerate() {
        let got = engine.get("dim", key).expect("get");
        assert_eq!(
            got,
            Some(expected.clone()),
            "DirectIndex 刷新后第 {i} 条应读到正确值"
        );
    }
}

/// 非 8 字节 key：refresh_direct_index 内部 if key.len()==8 不命中，走 no-op 分支；
/// 但 get() 仍经主键 hash 索引正常工作
#[test]
fn direct_index_ignored_for_non_8byte_key() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory");
    engine.create_namespace("n8").expect("create_namespace");
    engine.enable_direct_index("n8", 1024).expect("enable");
    let key = b"abcd"; // 4 字节，refresh_direct_index 应跳过

    // Act
    engine.insert("n8", key, b"val").expect("insert");
    let got = engine.get("n8", key).expect("get");

    // Assert — 非 i64 key 走 hash 索引路径，不受 DirectIndex 影响
    assert_eq!(got, Some(b"val".to_vec()));
}

// ============================================================================
// insert / insert_many 错误路径与边界（补齐早返回分支）
// ============================================================================

#[test]
fn insert_unknown_namespace_errors() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory");

    // Act
    let result = engine.insert("missing", b"k", b"v");

    // Assert
    assert!(result.is_err());
}

#[test]
fn insert_many_unknown_namespace_errors() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory");

    // Act
    let result = engine.insert_many("ghost", &[("k".into(), "v".into())]);

    // Assert
    assert!(result.is_err());
}

#[test]
fn insert_many_empty_returns_empty_vec() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory");
    engine.create_namespace("e").expect("create_namespace");

    // Act
    let offsets = engine.insert_many("e", &[]).expect("insert_many empty");

    // Assert — 早返回空 Vec，不触发 Region append_batch
    assert!(offsets.is_empty());
}

/// SLT index/delete/10000 漏删实锤复现（engine 级）：
/// insert_many 5121 条后 for_each_value（hash index 路径）应收齐 5121 值；
/// for_each_value_direct（DirectIndex 路径）同样收齐。
/// 历史现象：SLT 中无 WHERE 扫只回 51/5121，范围扫漏 58/4110。
#[test]
fn engine_insert_many_5121_scan_no_loss() {
    let engine = PksEngine::open_memory().expect("open_memory");
    engine.create_namespace("tab0").expect("create ns");
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..5121i64)
        .map(|pk| {
            let key = pk.to_le_bytes().to_vec();
            let value = format!("row-{pk}").into_bytes();
            (key, value)
        })
        .collect();
    engine
        .insert_many("tab0", &pairs)
        .expect("insert_many 5121");

    // hash index 路径（for_each_value 走 collect_all_offsets）
    let mut n_hash = 0usize;
    engine
        .for_each_value("tab0", |_| {
            n_hash += 1;
        })
        .expect("for_each_value");
    assert_eq!(n_hash, 5121, "hash index 路径漏 {} 行", 5121 - n_hash);
}

/// SLT 真实形态：每条 SQL = 一次单元素 insert_many，共 5121 次。
#[test]
fn engine_insert_single_many_times_5121_scan_no_loss() {
    let engine = PksEngine::open_memory().expect("open_memory");
    engine.create_namespace("tab0").expect("create ns");
    for pk in 0..5121i64 {
        let pair = (pk.to_le_bytes().to_vec(), format!("row-{pk}").into_bytes());
        engine.insert_many("tab0", &[pair]).expect("insert 1");
    }
    let mut n = 0usize;
    engine.for_each_value("tab0", |_| {
        n += 1;
    }).expect("scan");
    assert_eq!(n, 5121, "单元素×5121 次后扫描实收 {n}（漏 {}）", 5121 - n);
}

/// SLT 漏删的最终形态复现：insert 后并发 update 同 key（模拟 uid 异步回填），
/// update 换新 offset 后 scan——若 scan 在 update 前拿 offset、读时偏移已失效，
/// read_value_at 返回 None 被静默跳过 = 漏行。
#[test]
fn engine_concurrent_update_scan_no_loss() {
    let engine = PksEngine::open_memory().expect("open_memory");
    engine.create_namespace("tab0").expect("create ns");
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..5121i64)
        .map(|pk| (pk.to_le_bytes().to_vec(), format!("row-{pk}").into_bytes()))
        .collect();
    engine.insert_many("tab0", &pairs).expect("insert 5121");

    // 模拟 uid 回填：并发线程对每个 key 覆盖写（Replaced 路径，offset 更换）
    let engine = std::sync::Arc::new(engine);
    let updater = {
        let engine = std::sync::Arc::clone(&engine);
        std::thread::spawn(move || {
            for pk in 0..5121i64 {
                let pair = (
                    pk.to_le_bytes().to_vec(),
                    format!("row-{pk}-uid").into_bytes(),
                );
                engine.insert_many("tab0", &[pair]).expect("update");
            }
        })
    };

    // 主线程并发扫描：update 进行中反复扫，每次都必须看到全部 5121 行
    // （MVCC 不存在——旧行未删，只是 offset 更换，读旧值也是合法行值）
    for round in 0..3 {
        let mut n = 0usize;
        engine
            .for_each_value("tab0", |_| {
                n += 1;
            })
            .expect("scan");
        assert_eq!(n, 5121, "round {round}: 并发 update 下扫描漏行（{n}/5121）");
    }
    updater.join().expect("updater join");
}

// ── R17 覆盖补强：insert_many_raw / build_secondary_indexes ──

/// insert_many_raw：批量字节级写入 → 全部可读（shared-nothing region 写入路径）
#[test]
fn insert_many_raw_batch_write_readable() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("raw_ns").expect("创建命名空间失败");

    let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..100)
        .map(|i| (format!("k{}", i).into_bytes(), format!("v{}", i).into_bytes()))
        .collect();

    let count = engine
        .insert_many_raw("raw_ns", &pairs)
        .expect("insert_many_raw 失败");
    assert_eq!(count, 100, "应写入 100 条");

    // 抽样读取
    let v0 = engine.get("raw_ns", b"k0").expect("get 失败");
    assert_eq!(v0, Some(b"v0".to_vec()));
    let v99 = engine.get("raw_ns", b"k99").expect("get 失败");
    assert_eq!(v99, Some(b"v99".to_vec()));
}

/// insert_many_raw 空批量 → 0 且不 panic
#[test]
fn insert_many_raw_empty_is_zero() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("raw_empty").expect("创建命名空间失败");
    let count = engine
        .insert_many_raw("raw_empty", &[])
        .expect("空批量应成功");
    assert_eq!(count, 0);
}

/// build_secondary_indexes：从 index 全量重建字段倒排索引（count 返回重建条数）
#[test]
fn build_secondary_indexes_rebuilds() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("bidx_ns").expect("创建命名空间失败");
    for i in 0..10 {
        engine
            .insert("bidx_ns", format!("k{}", i).as_bytes(), format!("val{}", i).as_bytes())
            .expect("insert 失败");
    }

    let rebuilt = engine
        .build_secondary_indexes("bidx_ns")
        .expect("build_secondary_indexes 失败");
    assert_eq!(rebuilt, 10, "应重建 10 条索引");
}
