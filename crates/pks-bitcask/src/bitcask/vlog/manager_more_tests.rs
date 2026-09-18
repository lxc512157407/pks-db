//! vlog/manager.rs 补测（plan41.1 P1，2026-09-18）
//!
//! 缺口出处：9/12 llvm-cov 基线 60.82%（open_memory/open_disabled/clear_all/
//! 热值缓存路径/Advise/Drop 清理缺直接测试）。轮转分支需预置 256MB segment
//! 文件，超内存纪律，不测（保留缺口备注）。

use super::manager::VLogManager;
use super::{SEPARATION_THRESHOLD, VLogRef};

/// append → read 往返（活跃段路径）；同 ref 二读命中热值缓存
#[test]
fn append_read_roundtrip_and_hot_cache() {
    let mgr = VLogManager::open_memory().expect("open_memory");
    let payload = vec![7u8; 8192]; // 超过 SEPARATION_THRESHOLD 的典型大 value

    let r1 = mgr.append(&payload).expect("append#1");
    assert_eq!(r1.value_len as usize, payload.len());
    assert_eq!(mgr.read(&r1).expect("read#1"), payload);
    // 二读：走 hot_cache 分支，结果一致
    assert_eq!(mgr.read(&r1).expect("read#2 cached"), payload);

    let r2 = mgr.append(&payload).expect("append#2");
    assert_ne!(
        (r1.offset, r1.value_len),
        (r2.offset, r2.value_len),
        "两次 append 的 offset 必须不同"
    );
    assert_eq!(mgr.read(&r2).expect("read#3"), payload);
    mgr.sync().expect("sync");
}

/// 空值与单字节值也可走 vLog（append 契约不设下限）
#[test]
fn append_edge_sizes() {
    let mgr = VLogManager::open_memory().expect("open_memory");
    for size in [0usize, 1, 100] {
        let payload = vec![3u8; size];
        let r = mgr.append(&payload).expect("append");
        assert_eq!(mgr.read(&r).expect("read"), payload, "size={size}");
    }
}

/// should_separate：SEPARATION_THRESHOLD 边界（>= 分离）
#[test]
fn should_separate_threshold_boundary() {
    let mgr = VLogManager::open_disabled().expect("open_disabled");
    assert!(!mgr.should_separate(SEPARATION_THRESHOLD - 1));
    assert!(mgr.should_separate(SEPARATION_THRESHOLD));
    assert!(mgr.should_separate(SEPARATION_THRESHOLD * 10));
}

/// advise_access_pattern 三档不 panic（mmap advise 在各 Windows 版本可 no-op）
#[test]
fn advise_access_pattern_all_modes() {
    let mgr = VLogManager::open_memory().expect("open_memory");
    mgr.advise_access_pattern(super::segment::ScanMode::PointLookup)
        .expect("PointLookup");
    mgr.advise_access_pattern(super::segment::ScanMode::FullScan)
        .expect("FullScan");
    mgr.advise_access_pattern(super::segment::ScanMode::RangeScan)
        .expect("RangeScan");
}

/// 磁盘模式 clear_all：旧 segment 文件被删、旧 ref 读不回、新写入可用
#[test]
fn clear_all_disk_mode_removes_old_segments() {
    let dir = tempfile::Builder::new()
        .prefix("pks_vlog_clear")
        .tempdir()
        .expect("tempdir");
    let mgr = VLogManager::open(&dir.path().join("data.vlog")).expect("open disk");

    let payload = vec![1u8; 512];
    let old_ref = mgr.append(&payload).expect("append");
    assert_eq!(mgr.read(&old_ref).expect("read before clear"), payload);

    mgr.clear_all().expect("clear_all");

    // 旧 ref：segment 已换新，旧文件已删 → 读失败（Err 而非旧数据）
    assert!(
        mgr.read(&old_ref).is_err(),
        "clear_all 后旧 ref 不可读（数据已被清理）"
    );
    // 新写入正常
    let new_ref = mgr.append(&payload).expect("append after clear");
    assert_eq!(mgr.read(&new_ref).expect("read new"), payload);
}

/// 内存模式 Drop 清理：manager 掉后其 temp .vlog 文件不残留
#[test]
fn drop_memory_mode_cleans_vlog_files() {
    let base: std::path::PathBuf;
    let file_prefix: String;
    {
        let mgr = VLogManager::open_memory().expect("open_memory");
        base = mgr.base_path.clone();
        file_prefix = base
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let _ = mgr.append(&vec![9u8; 128]).expect("append");
        mgr.sync().expect("sync");
    } // Drop 在此触发

    let parent = base.parent().expect("temp parent");
    let leftovers: Vec<_> = std::fs::read_dir(parent)
        .expect("read temp dir")
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .map(|n| n.starts_with(&file_prefix) && n.ends_with(".vlog"))
                .unwrap_or(false)
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "Drop 后不应残留 .vlog 文件：{:?}",
        leftovers.iter().map(|e| e.file_name()).collect::<Vec<_>>()
    );
}

/// VLogRef 字段契约（journal 中 VLogRef 编解码的对端）
#[test]
fn vlog_ref_layout_contract() {
    let r = VLogRef {
        segment_id: 3,
        offset: 128,
        value_len: 64,
    };
    assert_eq!(r.segment_id, 3);
    assert_eq!(r.offset, 128);
    assert_eq!(r.value_len, 64);
}
