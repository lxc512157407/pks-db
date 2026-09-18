//! bitcask::region::manager 补测（plan41.1 P1，2026-09-18）
//!
//! 覆盖缺口出处：9/12 llvm-cov 基线 core 39.53% / ops 54.72% / rotate 29.70%，
//! 三文件自 9/3 后零改动且无配套测试（plan41.1-crate-cov-files 🔴 清单）。
//! 全部走真实 Journal（WriteThrough 落盘），不 mock。

use super::RegionManager;
use crate::bitcask::format::encode_insert_payload;
use crate::bitcask::journal::SyncPolicy;
use crate::bitcask::vlog::ScanMode;
use pks_common::entity::FieldType;
use pks_common::storage_config::{BitcaskParams, CamalParamsCache};
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// 磁盘模式 manager：tempdir + engine.journal 基文件（guard 活到测试结束）
fn disk_manager(tag: &str) -> (tempfile::TempDir, RegionManager) {
    let dir = tempfile::Builder::new()
        .prefix(tag)
        .tempdir()
        .expect("tempdir");
    let base = dir.path().join("engine.journal");
    let mgr = RegionManager::open(&base, SyncPolicy::WriteThrough).expect("open disk manager");
    (dir, mgr)
}

fn insert_payload(ns_id: u16, key: &[u8], value: &[u8]) -> Vec<u8> {
    encode_insert_payload(ns_id, key, value, 0, false).expect("encode insert")
}

// ── core.rs：打开 / 内存模式 / 元数据 ─────────────────────────────────

/// 空目录打开：创建 region 0（Open），磁盘模式 write_shards=0，path 回传
#[test]
fn open_disk_creates_region0() {
    let (_dir, mgr) = disk_manager("pks_mgr_open");
    assert_eq!(mgr.num_write_shards(), 0, "磁盘模式无并发 shard");
    assert_eq!(mgr.path(), _dir.path().join("engine.journal"));

    let metas = mgr.metas();
    assert_eq!(metas.len(), 1, "空目录只有 region 0");
    assert_eq!(metas[0].id, 0);
    assert_eq!(metas[0].state, crate::bitcask::region::types::RegionState::Open);
    assert_eq!(metas[0].record_count, 0);

    assert!(mgr.get_region(0).is_ok(), "region 0 存在");
    let err = mgr
        .get_region(7)
        .err()
        .expect("region 7 不存在应报错");
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    assert!(mgr.get_journal(7).is_none());
    assert!(mgr.get_journal(0).is_some());
}

/// 内存模式：shard 数为 2 的幂且在 [8,64]，每 shard 一个 Open region
#[test]
fn open_memory_shards_contract() {
    let mgr = RegionManager::open_memory().expect("open_memory");
    let shards = mgr.num_write_shards();
    assert!((8..=64).contains(&shards), "shard 数 {shards} 应在 [8,64]");
    assert!(shards.is_power_of_two(), "shard 数 {shards} 必须是 2 的幂");
    assert_eq!(mgr.metas().len(), shards, "每 shard 一个 region meta");
    assert_eq!(mgr.path().to_str(), Some(":memory:"));
    // active region = 0
    let ptr = mgr
        .append(&insert_payload(1, b"k", br#"{}"#))
        .expect("append");
    assert_eq!(RegionManager::region_id_of(ptr), 0);
}

/// sealed_regions 只回 Sealed；region_metas 与 metas 同构（下一代架构转换入口）
#[test]
fn sealed_regions_and_region_metas_filter_by_state() {
    let (_dir, mgr) = disk_manager("pks_mgr_seal");
    mgr.seal_and_activate(0, 1);
    // region 1 尚不存在于 regions map，但 seal_and_activate 只动 metas/active
    let sealed = mgr.sealed_regions();
    assert_eq!(sealed.len(), 1);
    assert_eq!(sealed[0].id, 0);
    assert_eq!(
        mgr.metas().len(),
        1,
        "seal 不新增 meta（region 1 未落盘）"
    );
    assert_eq!(mgr.region_metas().len(), mgr.metas().len());
}

/// register_ns_schema 注册后可重复覆盖（schema 热更新路径）
#[test]
fn register_ns_schema_roundtrip() {
    let mgr = RegionManager::open_memory().expect("open_memory");
    mgr.register_ns_schema(
        5,
        vec!["age".to_string()],
        vec![FieldType::I64],
    );
    // 重复注册不 panic（覆盖写）
    mgr.register_ns_schema(
        5,
        vec!["age".to_string(), "name".to_string()],
        vec![FieldType::I64, FieldType::String],
    );
    mgr.register_ns_schema(6, vec![], vec![]);
}

// ── ops.rs：追加 / 读取 / 扫描 / 同步 ─────────────────────────────────

/// append → read_at 往返；meta.record_count / file_size 实时更新
#[test]
fn append_read_roundtrip_updates_meta() {
    let (_dir, mgr) = disk_manager("pks_mgr_roundtrip");
    let p1 = insert_payload(1, b"k1", br#"{"age":30}"#);
    let p2 = insert_payload(1, b"k2", br#"{"age":40}"#);
    let ptr1 = mgr.append(&p1).expect("append p1");
    let ptr2 = mgr.append(&p2).expect("append p2");
    assert_eq!(RegionManager::region_id_of(ptr1), 0);
    assert_eq!(RegionManager::region_id_of(ptr2), 0);
    assert_ne!(ptr1, ptr2, "同 region 内 offset 必不同");

    let got = mgr.read_at(ptr1, p1.len()).expect("read_at p1");
    assert_eq!(got, p1, "read_at 往返无损");

    let metas = mgr.metas();
    assert_eq!(metas[0].record_count, 2);
    assert!(metas[0].file_size > 0);

    mgr.sync().expect("sync");
}

/// append_batch：offset 数量/region 归属正确；recovery_scan 全量回读
#[test]
fn append_batch_and_recovery_scan() {
    let (_dir, mgr) = disk_manager("pks_mgr_batch");
    let payloads: Vec<Vec<u8>> = (0..3)
        .map(|i| insert_payload(1, format!("k{i}").as_bytes(), br#"{"v":1}"#))
        .collect();
    let refs: Vec<&[u8]> = payloads.iter().map(|p| p.as_slice()).collect();
    let ptrs = mgr.append_batch(&refs).expect("append_batch");
    assert_eq!(ptrs.len(), 3);
    assert!(ptrs.iter().all(|p| RegionManager::region_id_of(*p) == 0));
    assert_eq!(mgr.metas()[0].record_count, 3, "批量路径也要累加计数");

    let scanned = mgr.recovery_scan().expect("recovery_scan");
    assert_eq!(scanned.len(), 3, "全量回读 3 条");
    for (payload, ptr) in &scanned {
        assert_eq!(RegionManager::region_id_of(*ptr), 0);
        assert!(
            payloads.iter().any(|p| p == payload),
            "回读 payload 必须与写入一致"
        );
    }
}

/// 内存模式 append_batch_to_region：指定 shard 落位 + record_count 实时累加
/// （BATCH13-🔴-4 契约：批量路径不更新计数是历史 bug，钉死）
#[test]
fn memory_append_batch_to_region_updates_count() {
    let mgr = RegionManager::open_memory().expect("open_memory");
    let shard = (mgr.num_write_shards() - 1) as u16;
    let payloads: Vec<Vec<u8>> = (0..4)
        .map(|i| insert_payload(1, format!("m{i}").as_bytes(), br#"{"v":2}"#))
        .collect();
    let refs: Vec<&[u8]> = payloads.iter().map(|p| p.as_slice()).collect();
    let ptrs = mgr
        .append_batch_to_region(shard, &refs)
        .expect("append_batch_to_region");
    assert_eq!(ptrs.len(), 4);
    assert!(
        ptrs.iter()
            .all(|p| RegionManager::region_id_of(*p) == shard),
        "必须落在指定 shard"
    );
    let meta = mgr
        .metas()
        .into_iter()
        .find(|m| m.id == shard)
        .expect("shard meta");
    assert_eq!(meta.record_count, 4, "BATCH13 契约：批量计数必须实时累加");

    // 跨 shard 读回
    let got = mgr.read_at(ptrs[0], payloads[0].len()).expect("cross read");
    assert_eq!(got, payloads[0]);
}

/// 零拷贝读 + 预取 + mmap 访问模式建议（不 panic 即契约）
#[test]
fn zero_copy_prefetch_and_advise() {
    let (_dir, mgr) = disk_manager("pks_mgr_zerocopy");
    let payload = insert_payload(1, b"z", br#"{"z":9}"#);
    let ptr = mgr.append(&payload).expect("append");

    let echo = mgr
        .read_zero_copy(ptr, payload.len(), |bytes| {
            assert_eq!(bytes, &payload[..]);
            bytes.len()
        })
        .expect("read_zero_copy");
    assert_eq!(echo, payload.len());

    mgr.prefetch_at(ptr);
    mgr.advise_all(ScanMode::PointLookup)
        .expect("advise PointLookup");
    mgr.advise_all(ScanMode::FullScan).expect("advise FullScan");
    mgr.advise_all(ScanMode::RangeScan)
        .expect("advise RangeScan");
}

/// 坏 payload：decode 失败只 warn，record_count 照常累加、不 panic
#[test]
fn garbage_payload_increments_count_without_panic() {
    let (_dir, mgr) = disk_manager("pks_mgr_garbage");
    let before = mgr.metas()[0].record_count;
    let ptr = mgr.append(&[0xFFu8, 0x00, 0x01]).expect("append garbage");
    let _ = mgr.read_at(ptr, 3); // 读回内容未定义，不 panic 即可
    assert_eq!(
        mgr.metas()[0].record_count,
        before + 1,
        "解码失败不影响计数"
    );
}

/// swap_file：metas 重置为仅 region 0（Open）、active 回 0
#[test]
fn swap_file_resets_to_region0() {
    let dir = tempfile::Builder::new()
        .prefix("pks_mgr_swap")
        .tempdir()
        .expect("tempdir");
    let base = dir.path().join("engine.journal");
    let replacement = dir.path().join("replacement.journal");
    std::fs::write(&replacement, b"").expect("write replacement");

    let mgr = RegionManager::open(&base, SyncPolicy::WriteThrough).expect("open");
    mgr.seal_and_activate(0, 1); // 制造脏状态
    mgr.swap_file(&replacement).expect("swap_file");

    let metas = mgr.metas();
    assert_eq!(metas.len(), 1, "swap 后仅 region 0");
    assert_eq!(metas[0].id, 0);
    assert_eq!(
        metas[0].state,
        crate::bitcask::region::types::RegionState::Open
    );
    assert_eq!(RegionManager::region_id_of(mgr.append(b"x").unwrap()), 0);
}

// ── rotate.rs：轮转 / 封印 / CAMAL 同步 / 排序索引查找 ────────────────

/// 轮转：超阈值后 seal 旧 region 并建排序索引/ZoneMap（JSON value 走回退解码）
#[test]
fn rotate_seals_and_builds_sorted_indexes() {
    let (_dir, mgr) = disk_manager("pks_mgr_rotate");
    // 阈值压到 1 字节：任何 append 都触发轮转（产品语义：写完即封、下一个落新 region）
    mgr.max_region_bytes.store(1, Ordering::Release);

    let p1 = insert_payload(1, b"a", br#"{"age":25}"#);
    let ptr1 = mgr.append(&p1).expect("append p1");
    assert_eq!(RegionManager::region_id_of(ptr1), 0);

    let p2 = insert_payload(1, b"b", br#"{"age":35}"#);
    let ptr2 = mgr.append(&p2).expect("append p2 触发轮转");
    assert_eq!(
        RegionManager::region_id_of(ptr2),
        1,
        "轮转后写入落 region 1"
    );

    // 阈值=1 时 append p2 自身也触发 region 1 轮转 → sealed = {0, 1}
    let sealed = mgr.sealed_regions();
    assert_eq!(sealed.len(), 2, "region 0/1 均已封存");
    let s0 = sealed.iter().find(|m| m.id == 0).expect("region 0 sealed");
    assert_eq!(s0.state, crate::bitcask::region::types::RegionState::Sealed);
    assert_eq!(s0.record_count, 1);
    assert!(
        s0.sorted_indexes.contains_key("age"),
        "封存时应从 JSON value 构建 age 排序索引"
    );
    assert!(
        s0.field_zone.fields.contains_key("age"),
        "聚合 ZoneMap 应有 age 条目"
    );
    let by_ns = s0.field_zones_by_ns.get(&1).expect("ns=1 ZoneMap");
    assert!(by_ns.fields.contains_key("age"), "ns 隔离 ZoneMap 应有 age");
    let s1 = sealed.iter().find(|m| m.id == 1).expect("region 1 sealed");
    assert_eq!(s1.record_count, 1, "region 1 收纳 p2 后即封");

    // 排序索引查找（走 find_range 二分回退）：各 region 只命中自己的行
    let hits0 = mgr
        .find_range_sorted(0, "age", 20.0, 30.0)
        .expect("region 0 有 age 索引");
    assert_eq!(hits0.len(), 1, "[20,30) 只命中 age=25");
    assert_eq!(hits0[0], ptr1);

    let hits1 = mgr
        .find_range_sorted(1, "age", 30.0, 36.0)
        .expect("region 1 有 age 索引");
    assert_eq!(hits1.len(), 1);
    assert_eq!(hits1[0], ptr2);

    assert!(mgr.has_sorted_index(0, "age"));
    assert!(mgr.has_sorted_index(1, "age"));
    assert!(!mgr.has_sorted_index(0, "nope"));
    assert!(!mgr.has_sorted_index(9, "age"), "不存在的 region 无索引");

    // 第三次写入落在 region 2（每次写完即轮转的接力链）
    let ptr3 = mgr
        .append(&insert_payload(1, b"c", br#"{"age":45}"#))
        .expect("append p3");
    assert_eq!(RegionManager::region_id_of(ptr3), 2);
}

/// CAMAL 同步：rotate 前从缓存取 region_size_mb 覆盖 max_region_bytes
#[test]
fn camal_cache_syncs_region_size_before_rotate() {
    let (_dir, mgr) = disk_manager("pks_mgr_camal");
    let cache = Arc::new(CamalParamsCache::new());
    let mut params = BitcaskParams::default();
    params.region_size_mb = 1; // 1MB —— 与默认不同即可观测
    cache.store_camal_params("t1", params);
    assert!(
        mgr.camal_cache.set(cache).is_ok(),
        "camal cache 只设置一次"
    );

    mgr.append(&insert_payload(1, b"c", br#"{}"#))
        .expect("append 触发 sync_camal_region_size");
    assert_eq!(
        mgr.max_region_bytes.load(Ordering::Acquire),
        1 * 1024 * 1024,
        "append 后 max_region_bytes 必须同步为 CAMAL 值"
    );
}

/// 内存模式永不轮转：阈值=1 也全落 region 0（memory 短路分支）
#[test]
fn memory_mode_never_rotates() {
    let mgr = RegionManager::open_memory().expect("open_memory");
    mgr.max_region_bytes.store(1, Ordering::Release);
    for i in 0..8 {
        let ptr = mgr
            .append(&insert_payload(1, format!("n{i}").as_bytes(), br#"{}"#))
            .expect("append");
        assert_eq!(RegionManager::region_id_of(ptr), 0, "内存模式不轮转");
    }
    assert!(
        mgr.sealed_regions().is_empty(),
        "内存模式无 sealed region"
    );
}

// ── 重开恢复：load_regions + build_meta_from_journal ─────────────────

/// 关闭重开：meta 从 journal 重建（record_count / key_zone）
#[test]
fn reopen_rebuilds_meta_from_journal() {
    let dir = tempfile::Builder::new()
        .prefix("pks_mgr_reopen")
        .tempdir()
        .expect("tempdir");
    let base = dir.path().join("engine.journal");

    let ptrs = {
        let mgr = RegionManager::open(&base, SyncPolicy::WriteThrough).expect("open#1");
        let p1 = insert_payload(3, b"rk1", br#"{"score":1.5}"#);
        let p2 = insert_payload(3, b"rk2", br#"{"score":2.5}"#);
        let ptrs = vec![mgr.append(&p1).unwrap(), mgr.append(&p2).unwrap()];
        mgr.sync().expect("sync before drop");
        ptrs
    };

    let mgr = RegionManager::open(&base, SyncPolicy::WriteThrough).expect("open#2");
    let metas = mgr.metas();
    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].record_count, 2, "重开后 record_count 从 journal 重建");
    // 重开读取仍可用
    let p1 = insert_payload(3, b"rk1", br#"{"score":1.5}"#);
    assert_eq!(mgr.read_at(ptrs[0], p1.len()).unwrap(), p1);
}
