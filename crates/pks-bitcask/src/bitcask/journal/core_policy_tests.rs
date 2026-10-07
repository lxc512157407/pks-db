//! journal/core.rs 同步策略矩阵补测（plan41.1 P1 wave-2，2026-09-18）
//!
//! 缺口出处：R17 llvm-cov journal/core.rs 60.5%——AsyncFlush 全家
//! （AsyncIoWorker/async_flush/wait_io_task/sync 异步支）、append_batch
//! 双路径、阈值自动 flush、重开真 mmap、open_memory delete_on_drop。
//! core_swap_tests 已盖 swap/GroupCommit/WriteThrough 基础面，本文件不重复。

use super::Journal;
use super::super::types::SyncPolicy;
use std::path::Path;

fn payload(n: u8) -> Vec<u8> {
    vec![n; 16]
}

// ── open：重开已有文件走真 mmap（Windows 空 mmap 占位之外的主路径） ────

#[test]
fn open_existing_file_real_mmap_readback() {
    let dir = tempfile::Builder::new()
        .prefix("pks_jr_reopen")
        .tempdir()
        .unwrap();
    let path = dir.path().join("j.journal");
    {
        let j = Journal::open(&path, SyncPolicy::WriteThrough).unwrap();
        j.append(&payload(1)).unwrap();
        j.append(&payload(2)).unwrap();
        let sz = j.file_size();
        assert!(sz > 0);
        j.sync().unwrap();
    }
    let j2 = Journal::open(&path, SyncPolicy::WriteThrough).unwrap();
    assert_eq!(j2.file_size(), {
        let j3 = Journal::open(&path, SyncPolicy::WriteThrough).unwrap();
        j3.file_size()
    }, "重开 file_size 稳定（write_pos 取自文件长度）");
    let scanned = j2.recovery_scan().unwrap();
    assert_eq!(scanned.len(), 2, "重开 recovery_scan 全量回读");
    assert_eq!(scanned[0].0, payload(1));
}

// ── open_memory：delete_on_drop 契约 ─────────────────────────────────

#[test]
fn open_memory_deletes_file_on_drop() {
    let j = Journal::open_memory().unwrap();
    let path = j.path.clone();
    j.append(&payload(9)).unwrap();
    j.sync().unwrap();
    assert!(path.exists(), "存活期间文件存在");
    drop(j);
    assert!(!path.exists(), "drop 后内存模式 journal 文件必须清理");
}

// ── OnFlush：缓冲到 sync 才落盘（buffer→flush_batch→fsync 支路） ─────

#[test]
fn onflush_append_buffers_until_sync() {
    let dir = tempfile::Builder::new()
        .prefix("pks_jr_onflush")
        .tempdir()
        .unwrap();
    let j = Journal::open(&dir.path().join("j.journal"), SyncPolicy::OnFlush).unwrap();
    let o1 = j.append(&payload(1)).unwrap();
    let o2 = j.append(&payload(2)).unwrap();
    assert!(o2.get() > o1.get(), "offset 单调");

    // 未 sync：缓冲未落盘，扫描为空
    assert_eq!(
        j.recovery_scan().unwrap().len(),
        0,
        "OnFlush 缓冲期内 recovery_scan 不得见到数据"
    );

    j.sync().unwrap();
    let scanned = j.recovery_scan().unwrap();
    assert_eq!(scanned.len(), 2, "sync 后全量可见");
    assert_eq!(scanned[0].0, payload(1));
    assert_eq!(scanned[1].0, payload(2));
}

// ── GroupCommit：阈值触发自动 flush（auto_flush 同步支路） ────────────

#[test]
fn groupcommit_threshold_triggers_autoflush() {
    let dir = tempfile::Builder::new()
        .prefix("pks_jr_gcthr")
        .tempdir()
        .unwrap();
    let j = Journal::open(
        &dir.path().join("j.journal"),
        SyncPolicy::GroupCommit { max_batch: 2 },
    )
    .unwrap();
    // 压低阈值：每 1 条即达 batch_max_count → append 内触发 auto_flush
    j.writer.write().batch_max_count = 1;

    j.append(&payload(1)).unwrap();
    j.append(&payload(2)).unwrap();
    // 阈值已达：数据应已落盘（无需显式 sync）
    assert!(
        j.recovery_scan().unwrap().len() >= 1,
        "达阈值后 auto_flush 必须已把缓冲写入文件"
    );
    j.sync().unwrap();
    assert_eq!(j.recovery_scan().unwrap().len(), 2);
}

// ── append_batch：GroupCommit 缓冲批量 ────────────────────────────────

#[test]
fn append_batch_groupcommit_buffers_all() {
    let dir = tempfile::Builder::new()
        .prefix("pks_jr_gcbatch")
        .tempdir()
        .unwrap();
    let j = Journal::open(
        &dir.path().join("j.journal"),
        SyncPolicy::GroupCommit { max_batch: 8 },
    )
    .unwrap();
    let (p1, p2, p3) = (payload(1), payload(2), payload(3));
    let refs: Vec<&[u8]> = vec![&p1, &p2, &p3];
    let batch = j.append_batch(&refs).unwrap();
    assert_eq!(batch.offsets.len(), 3);
    assert!(
        batch.offsets.windows(2).all(|w| w[0].get() < w[1].get()),
        "batch 内 offset 严格递增"
    );
    j.sync().unwrap();
    let scanned = j.recovery_scan().unwrap();
    assert_eq!(scanned.len(), 3);
    for (i, (p, _)) in scanned.iter().enumerate() {
        assert_eq!(p, &payload((i + 1) as u8));
    }
}

/// 空 batch：早退返回空 offsets（不碰文件）
#[test]
fn append_batch_empty_is_noop() {
    let dir = tempfile::Builder::new()
        .prefix("pks_jr_empty")
        .tempdir()
        .unwrap();
    let j = Journal::open(&dir.path().join("j.journal"), SyncPolicy::WriteThrough).unwrap();
    let before = j.file_size();
    let batch = j.append_batch(&[]).unwrap();
    assert!(batch.offsets.is_empty());
    assert_eq!(j.file_size(), before, "空批量不得改变文件");
}

// ── append_batch：WriteThrough 直写（含 offset/读回逐条校验） ─────────

#[test]
fn append_batch_writethrough_offsets_and_readback() {
    let dir = tempfile::Builder::new()
        .prefix("pks_jr_wtb")
        .tempdir()
        .unwrap();
    let j = Journal::open(&dir.path().join("j.journal"), SyncPolicy::WriteThrough).unwrap();
    let payloads = [payload(1), payload(2), payload(3), payload(4)];
    let refs: Vec<&[u8]> = payloads.iter().map(|p| p.as_slice()).collect();
    let batch = j.append_batch(&refs).unwrap();
    assert_eq!(batch.offsets.len(), 4);
    for (i, off) in batch.offsets.iter().enumerate() {
        let got = j.read_at(off.get(), payloads[i].len()).unwrap();
        assert_eq!(got, payloads[i], "第 {i} 条批量直写读回一致");
    }
}

// ── AsyncFlush：后台 IO 线程 + sync 排空（背压交接全链路） ────────────

#[test]
fn asyncflush_end_to_end_drain_on_sync() {
    let dir = tempfile::Builder::new()
        .prefix("pks_jr_async")
        .tempdir()
        .unwrap();
    let j = Journal::open(&dir.path().join("j.journal"), SyncPolicy::AsyncFlush).unwrap();
    // 每条即达阈值 → append 触发 async_flush（swap batch_buf → channel）
    j.writer.write().batch_max_count = 1;

    j.append(&payload(1)).unwrap();
    j.append(&payload(2)).unwrap();
    // append 返回即 offset 生效（异步落盘前）——🔴-18.29 契约
    j.sync().unwrap(); // 排空后台队列 + fsync（Sync ACK）

    let scanned = j.recovery_scan().unwrap();
    assert_eq!(scanned.len(), 2, "sync 后两条都必须可见");
    assert_eq!(scanned[0].0, payload(1));
    assert_eq!(scanned[1].0, payload(2));
}

#[test]
fn asyncflush_no_threshold_stays_buffered_until_sync() {
    let dir = tempfile::Builder::new()
        .prefix("pks_jr_asyncbuf")
        .tempdir()
        .unwrap();
    let j = Journal::open(&dir.path().join("j.journal"), SyncPolicy::AsyncFlush).unwrap();
    j.append(&payload(7)).unwrap();
    // 未达阈值：缓冲仍在前台（未投递也未写盘）
    assert_eq!(j.recovery_scan().unwrap().len(), 0);
    j.sync().unwrap(); // 前台 swap → 后台写 → ACK
    let scanned = j.recovery_scan().unwrap();
    assert_eq!(scanned.len(), 1);
    assert_eq!(scanned[0].0, payload(7));
}

// ── swap_file：AsyncFlush 待写队列先排空再替换（compact 原子性） ──────

#[test]
fn swap_file_asyncflush_drains_pending_writes() {
    let dir = tempfile::Builder::new()
        .prefix("pks_jr_swapasync")
        .tempdir()
        .unwrap();
    let j = Journal::open(&dir.path().join("j.journal"), SyncPolicy::AsyncFlush).unwrap();
    j.writer.write().batch_max_count = 100; // 不触发阈值，把数据压在缓冲/队列里
    j.append(&payload(1)).unwrap();
    j.append(&payload(2)).unwrap();

    // replacement = 同一批 payload 的合法帧（compact 产物）
    let replacement = dir.path().join("compact.journal");
    {
        use crate::bitcask::format::encode_frame;
        let mut buf = Vec::new();
        encode_frame(&mut buf, &payload(1)).unwrap();
        encode_frame(&mut buf, &payload(2)).unwrap();
        std::fs::write(&replacement, &buf).unwrap();
    }

    j.swap_file(&replacement).unwrap();
    // swap 内部已排空队列并替换文件：两条数据仍可读
    let scanned = j.recovery_scan().unwrap();
    assert_eq!(scanned.len(), 2, "swap 后数据完整");
    assert_eq!(scanned[0].0, payload(1));
    // swap 后可继续追加（新句柄生效）
    j.append(&payload(3)).unwrap();
    j.sync().unwrap();
    assert_eq!(j.recovery_scan().unwrap().len(), 3, "swap 后追加不丢");
}
