//! journal/core.rs 专项覆盖率补强测试
//!
//! 补强 src/storage/bitcask/journal/core.rs 中未被 journal_tests.rs 覆盖的分支：
//! - GroupCommit 字节阈值触发 flush_batch（append L84-88 / append_batch L159-163）
//! - GroupCommit 计数阈值触发 flush_batch（同上）
//! - advise_access_pattern 空 mmap 早返回（L276-278）
//! - advise_access_pattern 非空 mmap 在非 Linux/Android 平台的 no-op 分支（L290-295）
//!
//! 注：checked_add 溢出防御路径（L73-78/102-107/113-118/147-152/181-186/193-198）
//! 需要 write_pos 接近 u64::MAX，无法在不 mock 文件系统的集成测试中触发，
//! 属于设计性不可达防御代码。

use pks_db::storage::bitcask::format;
use pks_db::storage::bitcask::journal::{Journal, SyncPolicy};
use pks_db::storage::bitcask::vlog::ScanMode;

// ── GroupCommit 阈值 flush 路径 ─────────────────────────────────────────
//
// batch_max_bytes = 256 * 1024 = 262144 字节
// batch_max_count = 1024 条记录
// 任一阈值达到都会触发 flush_batch()。

/// 单条 append 负载 >= 256KB（扣除帧头 12 字节）触发字节阈值 flush
///
/// 覆盖 core.rs L84-88：`if writer.batch_buf.len() >= writer.batch_max_bytes`
/// 分支为真时执行 `writer.flush_batch()?`。
#[test]
fn append_group_commit_byte_threshold_flushes() {
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = dir.path().join("gc_byte_threshold.journal");
    // OnFlush 走 GroupCommit 缓冲路径（非 WriteThrough）
    let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("打开 journal 失败");

    // 帧 = FRAME_HEADER_SIZE(8) + FRAME_CRC_SIZE(4) + payload = 12 + payload
    // 要让 batch_buf.len() >= 262144，payload 至少 262144 - 12 = 262132 字节
    let large_payload = vec![0xABu8; 262_132];
    // append 返回 payload 在文件中的起始偏移（帧头之后），首条记录应为 FRAME_HEADER_SIZE=8
    let offset = journal.append(&large_payload).expect("append 大负载失败");
    assert_eq!(
        offset,
        format::FRAME_HEADER_SIZE as u64,
        "首条 payload 偏移应为帧头大小 8"
    );

    // 字节阈值触发 flush_batch 后 write_pos 应推进到帧末尾
    let expected_pos = format::FRAME_OVERHEAD as u64 + large_payload.len() as u64;
    let pos_after = journal.write_pos();
    assert!(
        pos_after >= expected_pos,
        "write_pos {pos_after} 应 >= 帧总长 {expected_pos}（阈值 flush 应已落盘）"
    );

    // 数据可恢复
    journal.sync().expect("sync 失败");
    let records = journal.recovery_scan().expect("recovery 失败");
    assert_eq!(records.len(), 1, "应恢复出 1 条记录");
    assert_eq!(records[0].0.len(), large_payload.len(), "负载长度应一致");
}

/// 连续 1024+ 次 append 触发计数阈值 flush
///
/// 覆盖 core.rs L85-88：`|| writer.batch_count >= writer.batch_max_count`
/// 分支为真时执行 flush。
#[test]
fn append_group_commit_count_threshold_flushes() {
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = dir.path().join("gc_count_threshold.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("打开 journal 失败");

    // batch_max_count = 1024，写入 1025 条小记录必然在第 1024 条触发 flush
    let small = b"x";
    for _ in 0..1025 {
        journal.append(small).expect("append 失败");
    }

    // 触发阈值 flush 后 write_pos 应 > 0（已落盘）
    let pos = journal.write_pos();
    assert!(pos > 0, "阈值 flush 后 write_pos 应 > 0，实际 {pos}");

    // 数据完整性
    journal.sync().expect("sync 失败");
    let records = journal.recovery_scan().expect("recovery 失败");
    assert_eq!(records.len(), 1025, "应恢复出 1025 条记录");
}

/// append_batch 单批总字节数 >= 256KB 触发字节阈值 flush
///
/// 覆盖 core.rs L159-163：append_batch 中的字节阈值 flush 分支。
#[test]
fn append_batch_group_commit_byte_threshold_flushes() {
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = dir.path().join("gc_batch_byte.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("打开 journal 失败");

    // 构造 4 个 70KB 负载，总帧字节数 = 4 * (12 + 70000) = 280048 >= 262144
    let big = vec![0xCDu8; 70_000];
    let payloads: Vec<&[u8]> = std::iter::repeat(big.as_slice()).take(4).collect();

    let result = journal.append_batch(&payloads).expect("append_batch 失败");
    assert_eq!(result.offsets.len(), 4, "应返回 4 个偏移");

    // 字节阈值触发 flush，write_pos 应 > 0
    let pos = journal.write_pos();
    assert!(
        pos >= 4 * (format::FRAME_OVERHEAD as u64 + 70_000),
        "字节阈值 flush 后 write_pos {pos} 应 >= 4 帧总长"
    );

    // 恢复验证
    journal.sync().expect("sync 失败");
    let records = journal.recovery_scan().expect("recovery 失败");
    assert_eq!(records.len(), 4, "应恢复出 4 条记录");
    for r in &records {
        assert_eq!(r.0.len(), big.len(), "每条负载长度应一致");
    }
}

/// append_batch 单批 1024+ 条触发计数阈值 flush
///
/// 覆盖 core.rs L160-163：append_batch 中的计数阈值 flush 分支。
#[test]
fn append_batch_group_commit_count_threshold_flushes() {
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = dir.path().join("gc_batch_count.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("打开 journal 失败");

    // 1025 条小负载：总字节数远 < 256KB，但 count >= 1024 触发 flush
    let small = b"y";
    let payloads: Vec<&[u8]> = std::iter::repeat(small.as_slice()).take(1025).collect();

    let result = journal.append_batch(&payloads).expect("append_batch 失败");
    assert_eq!(result.offsets.len(), 1025, "应返回 1025 个偏移");

    let pos = journal.write_pos();
    assert!(pos > 0, "计数阈值 flush 后 write_pos 应 > 0，实际 {pos}");

    journal.sync().expect("sync 失败");
    let records = journal.recovery_scan().expect("recovery 失败");
    assert_eq!(records.len(), 1025, "应恢复出 1025 条记录");
}

// ── advise_access_pattern 分支 ──────────────────────────────────────────
//
// 空 mmap（len == 0）早返回 L276-278；
// 非 Linux/Android 平台进入 L290-293 的 no-op 块，最终 L295 返回 Ok。

/// 对刚打开的空 journal 调用 advise_access_pattern 应早返回 Ok（state.len == 0）
///
/// 覆盖 core.rs L276-278：`if state.len == 0 { return Ok(()); }`
#[test]
fn advise_access_pattern_empty_mmap_returns_early() {
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = dir.path().join("advise_empty.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("打开 journal 失败");

    // 未写入任何数据，mmap len == 0
    for mode in [
        ScanMode::PointLookup,
        ScanMode::FullScan,
        ScanMode::RangeScan,
    ] {
        let r = journal.advise_access_pattern(mode);
        assert!(r.is_ok(), "空 mmap 的 advise_access_pattern 应返回 Ok");
    }
}

/// 对非空 journal（reopen 后 mmap_state.len > 0）调用 advise_access_pattern 走 no-op 分支
///
/// 覆盖 core.rs L278（if 块闭合）+ L290-295（非 Linux/Android no-op 块 + 最终 Ok）。
///
/// 关键：mmap_state.len 在 open() 时从文件大小读取，append/sync 不会刷新 mmap_state。
/// 因此必须先写入数据 → drop → 重新打开，使新 Journal 的 mmap_state.len > 0。
#[test]
fn advise_access_pattern_non_empty_mmap_noop_on_windows() {
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = dir.path().join("advise_nonempty.journal");

    // 第一阶段：写入数据并 sync，然后 drop 使文件句柄释放
    {
        let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("打开 journal 失败");
        let payload = b"payload-for-advise-access-pattern-test";
        journal.append(payload).expect("append 失败");
        journal.sync().expect("sync 失败");
        // drop journal → flush_batch + 释放文件句柄
    }

    // 第二阶段：重新打开同一文件，此时 mmap_state.len = 文件大小 > 0
    let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("重新打开 journal 失败");

    // 三种 ScanMode 都应成功：跳过 L276-278 的空 mmap 早返回，
    // 进入 L290-293 的 no-op 块（Windows），最终 L295 返回 Ok
    for mode in [
        ScanMode::PointLookup,
        ScanMode::FullScan,
        ScanMode::RangeScan,
    ] {
        let r = journal.advise_access_pattern(mode);
        assert!(
            r.is_ok(),
            "非空 mmap 的 advise_access_pattern({mode:?}) 应返回 Ok"
        );
    }
}

// ── AsyncFlush 模式正确性测试 ────────────────────────────────────────────
//
// 验证异步刷盘：前台写入后数据先入内存（batch_buf → channel），
// sync() 等待后台 IO 线程完成 write_all + sync_data 后返回，
// 数据可恢复。

/// AsyncFlush：单条写入 + sync 后数据可恢复
#[test]
fn async_flush_append_sync_recover() {
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = dir.path().join("async_append.journal");
    let payload = b"async-flush-payload-001";

    let offset = {
        let journal =
            Journal::open(&path, SyncPolicy::AsyncFlush).expect("打开 AsyncFlush journal 失败");
        let off = journal.append(payload).expect("async append 失败");
        journal.sync().expect("async sync 失败");
        off
        // drop：后台线程 shutdown + join + sync_all 兜底
    };

    // 重新打开验证数据
    let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("reopen 失败");
    assert_eq!(
        offset,
        format::FRAME_HEADER_SIZE as u64,
        "首条 payload 偏移应为帧头大小"
    );
    let records = journal.recovery_scan().expect("recovery 失败");
    assert_eq!(records.len(), 1, "应恢复出 1 条记录");
    assert_eq!(records[0].0, payload, "恢复数据应一致");
}

/// AsyncFlush：批量写入（触发自动 swap chunk）+ sync 后全部可恢复
#[test]
fn async_flush_batch_threshold_auto_swap() {
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = dir.path().join("async_batch.journal");
    let count = 2000; // 超过 batch_max_count(1024)，触发自动 swap

    let offsets = {
        let journal =
            Journal::open(&path, SyncPolicy::AsyncFlush).expect("打开 AsyncFlush journal 失败");
        let payloads: Vec<Vec<u8>> = (0..count).map(|i| format!("batch-item-{i}").into_bytes()).collect();
        let refs: Vec<&[u8]> = payloads.iter().map(|p| p.as_slice()).collect();
        let result = journal.append_batch(&refs).expect("async append_batch 失败");
        assert_eq!(result.offsets.len(), count, "offsets 数量应匹配");
        journal.sync().expect("async sync 失败");
        result.offsets
    };

    let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("reopen 失败");
    let records = journal.recovery_scan().expect("recovery 失败");
    assert_eq!(records.len(), count, "应恢复出全部记录");
    // 验证首条内容
    assert_eq!(
        records[0].0,
        b"batch-item-0".to_vec(),
        "首条数据应一致"
    );
    let _ = offsets; // offsets 合法即说明前台无阻塞完成
}

/// AsyncFlush：Drop 兜底——不调用 sync()，仅 drop 也应保证数据落盘
///
/// 这是异步模式的底线保证：io_loop 退出前 sync_all，Drop 会 shutdown + join。
#[test]
fn async_flush_drop_ensures_durability() {
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = dir.path().join("async_drop.journal");
    let payload = b"drop-durability-check";

    {
        let journal =
            Journal::open(&path, SyncPolicy::AsyncFlush).expect("打开 AsyncFlush journal 失败");
        // 写入但不 sync——数据在前台 batch_buf 中（或已 swap 到 channel）
        journal.append(payload).expect("async append 失败");
        // append 未达阈值，batch_buf 仍在内存；Drop 时 async_flush_from_tx 推到后台，
        // 随后 Shutdown → io_loop sync_all 兜底落盘
    }

    let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("reopen 失败");
    let records = journal.recovery_scan().expect("recovery 失败");
    assert_eq!(records.len(), 1, "Drop 后应恢复出 1 条记录（兜底落盘）");
    assert_eq!(records[0].0, payload, "恢复数据应一致");
}
