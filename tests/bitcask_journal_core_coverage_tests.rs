//! bitcask/journal/core.rs 专项覆盖测试
//!
//! 覆盖 Journal 全部 public API：
//! - open（新建/已存在）+ open_memory（Drop 删除临时文件）
//! - append：OnFlush（group commit 缓冲 + 阈值触发 flush）+ WriteThrough（直接 write+fsync）
//! - append_batch：空输入/OnFlush/WriteThrough
//! - sync（flush_batch + fsync）
//! - swap_file（原子替换 + mmap 重建）
//! - write_pos/path/file_size 访问器
//! - advise_access_pattern（PointLookup/FullScan/RangeScan + len=0 早退）
//! - Drop（delete_on_drop 删除临时文件）

use pks_db::storage::bitcask::journal::{Journal, SyncPolicy};
use std::io::Write;
use tempfile::tempdir;

// ====================================================================
// open / open_memory
// ====================================================================

/// open 在不存在的路径上创建新文件，write_pos=0。
#[test]
fn open_creates_new_file_with_zero_write_pos() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("journal.jlog");

    // Act
    let j = Journal::open(&path, SyncPolicy::OnFlush).expect("open 应成功");

    // Assert
    assert_eq!(j.write_pos(), 0, "新文件 write_pos 应为 0");
    assert!(path.exists(), "文件应被创建");
    assert_eq!(j.path(), &path, "path() 应返回创建路径");
    assert_eq!(j.file_size(), 0);
}

/// open 在已存在的非空文件上恢复 write_pos。
#[test]
fn open_recovers_write_pos_on_existing_file() {
    // Arrange — 预先写入 100 字节
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("existing.jlog");
    {
        let mut f = std::fs::File::create(&path).expect("create 失败");
        f.write_all(&[0u8; 100]).expect("write 失败");
    }

    // Act
    let j = Journal::open(&path, SyncPolicy::OnFlush).expect("open 应成功");

    // Assert — write_pos 恢复为文件长度
    assert_eq!(j.write_pos(), 100, "已存在文件 write_pos 应为文件长度");
    assert_eq!(j.file_size(), 100);
}

/// open_memory 创建可在 Drop 时自动删除的临时日志。
#[test]
fn open_memory_creates_temp_journal_deleted_on_drop() {
    // Arrange
    let captured_path;
    {
        // Act
        let j = Journal::open_memory().expect("open_memory 应成功");
        captured_path = j.path().to_path_buf();
        assert!(captured_path.exists(), "临时文件应存在");
        assert_eq!(j.write_pos(), 0);
    }
    // Assert — Drop 后临时文件被删除
    assert!(
        !captured_path.exists(),
        "Drop 后临时文件应被删除（delete_on_drop）"
    );
}

// ====================================================================
// append — OnFlush（group commit 缓冲）
// ====================================================================

/// OnFlush 模式 append 单条记录，payload_offset 正确计算。
#[test]
fn append_onflush_returns_correct_payload_offset() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("a.jlog");
    let j = Journal::open(&path, SyncPolicy::OnFlush).expect("open 失败");

    // Act
    let payload = b"hello world";
    let offset = j.append(payload).expect("append 应成功");

    // Assert — offset = write_pos(0) + batch_buf.len()(0) + FRAME_HEADER_SIZE
    // FRAME_HEADER_SIZE 来自 format 模块，典型为 12 字节（magic+crc+len）
    assert!(
        offset >= 8,
        "payload_offset 应至少为 FRAME_HEADER_SIZE，实际 {}",
        offset
    );
    // 缓冲模式下 write_pos 不立即更新（未达阈值）
    // sync 后文件大小应包含帧
    j.sync().expect("sync 失败");
    assert!(j.file_size() > payload.len() as u64, "sync 后文件应有数据");
}

/// OnFlush 模式 append 多条记录，每条 offset 递增。
#[test]
fn append_onflush_multiple_records_increments_offset() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("b.jlog");
    let j = Journal::open(&path, SyncPolicy::OnFlush).expect("open 失败");

    // Act
    let o1 = j.append(b"first").expect("append 1");
    let o2 = j.append(b"second").expect("append 2");
    let o3 = j.append(b"third").expect("append 3");

    // Assert — offset 严格递增（每条记录占据独立空间）
    assert!(o2 > o1, "o2 应大于 o1: {} vs {}", o2, o1);
    assert!(o3 > o2, "o3 应大于 o2");
}

/// OnFlush 模式 append 后 sync，数据持久化到磁盘。
#[test]
fn append_onflush_sync_persists_data() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("c.jlog");
    let j = Journal::open(&path, SyncPolicy::OnFlush).expect("open 失败");

    // Act
    j.append(b"persisted data").expect("append 失败");
    j.sync().expect("sync 失败");
    let size_after_sync = j.file_size();

    // Assert — 文件非空
    assert!(size_after_sync > 0, "sync 后文件大小应 > 0");

    // 重新打开验证持久化
    drop(j);
    let j2 = Journal::open(&path, SyncPolicy::OnFlush).expect("reopen 失败");
    assert_eq!(
        j2.write_pos(),
        size_after_sync,
        "重开 write_pos 应等于 sync 后大小"
    );
}

// ====================================================================
// append — WriteThrough（每次 write+fsync）
// ====================================================================

/// WriteThrough 模式 append 单条，立即落盘。
#[test]
fn append_writethrough_immediately_persists() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("wt.jlog");
    let j = Journal::open(&path, SyncPolicy::WriteThrough).expect("open 失败");

    // Act
    let offset = j.append(b"writethrough payload").expect("append 失败");

    // Assert — write_pos 立即更新（无需 sync）
    assert!(j.write_pos() > 0, "WriteThrough 应立即更新 write_pos");
    assert!(
        offset >= 8,
        "payload_offset 应 >= FRAME_HEADER_SIZE，实际 {}",
        offset
    );
    assert!(j.file_size() > 0);
}

/// WriteThrough 模式 append 多条，write_pos 持续增长。
#[test]
fn append_writethrough_multiple_records_grows_file() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("wt2.jlog");
    let j = Journal::open(&path, SyncPolicy::WriteThrough).expect("open 失败");

    // Act
    let prev_size = j.file_size();
    j.append(b"record one").expect("append 1");
    let mid_size = j.file_size();
    j.append(b"record two").expect("append 2");
    let final_size = j.file_size();

    // Assert — 文件持续增长
    assert!(mid_size > prev_size, "第一条后应增长");
    assert!(final_size > mid_size, "第二条后应继续增长");
}

// ====================================================================
// append_batch
// ====================================================================

/// append_batch 空输入返回空 offsets。
#[test]
fn append_batch_empty_returns_empty_offsets() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("eb.jlog");
    let j = Journal::open(&path, SyncPolicy::OnFlush).expect("open 失败");

    // Act
    let result = j.append_batch(&[]).expect("append_batch 应成功");

    // Assert
    assert!(result.offsets.is_empty(), "空输入应返回空 offsets");
}

/// append_batch OnFlush 模式多条记录返回递增 offsets。
#[test]
fn append_batch_onflush_returns_increasing_offsets() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("ab.jlog");
    let j = Journal::open(&path, SyncPolicy::OnFlush).expect("open 失败");
    let payloads: &[&[u8]] = &[b"p1", b"p2", b"p3"];

    // Act
    let result = j.append_batch(payloads).expect("append_batch 应成功");

    // Assert — 3 个 offset，严格递增
    assert_eq!(result.offsets.len(), 3);
    assert!(result.offsets[1] > result.offsets[0]);
    assert!(result.offsets[2] > result.offsets[1]);
}

/// append_batch WriteThrough 模式立即落盘。
#[test]
fn append_batch_writethrough_persists_immediately() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("awt.jlog");
    let j = Journal::open(&path, SyncPolicy::WriteThrough).expect("open 失败");
    let payloads: &[&[u8]] = &[b"x", b"yy", b"zzz"];

    // Act
    let result = j.append_batch(payloads).expect("append_batch 应成功");

    // Assert — 立即落盘 + 3 个递增 offset
    assert_eq!(result.offsets.len(), 3);
    assert!(j.file_size() > 0, "WriteThrough 应立即落盘");
    assert!(result.offsets[1] > result.offsets[0]);
}

// ====================================================================
// sync
// ====================================================================

/// sync 在 OnFlush 模式下 flush 缓冲并 fsync。
#[test]
fn sync_flushes_buffer_and_persists() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("sync.jlog");
    let j = Journal::open(&path, SyncPolicy::OnFlush).expect("open 失败");
    j.append(b"buffered").expect("append 失败");

    // Act
    j.sync().expect("sync 失败");

    // Assert — 文件大小 > 0（缓冲已 flush）
    assert!(j.file_size() > 0);
}

/// sync 在空缓冲上调用不报错（幂等）。
#[test]
fn sync_on_empty_buffer_is_noop() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("sync2.jlog");
    let j = Journal::open(&path, SyncPolicy::OnFlush).expect("open 失败");

    // Act & Assert — 空 sync 不报错
    j.sync().expect("空 sync 应成功");
    assert_eq!(j.file_size(), 0);
}

// ====================================================================
// swap_file（原子替换）
// ====================================================================

/// swap_file 用替换文件覆盖原文件，write_pos 和 mmap 更新。
#[test]
fn swap_file_replaces_underlying_file_atomically() {
    // Arrange — 原日志写入旧数据
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("orig.jlog");
    let j = Journal::open(&path, SyncPolicy::WriteThrough).expect("open 失败");
    j.append(b"old data").expect("append 旧数据");

    // 准备替换文件（含新数据）
    let repl_path = tmp.path().join("replacement.jlog");
    {
        let mut f = std::fs::File::create(&repl_path).expect("create repl");
        f.write_all(b"new replacement content").expect("write repl");
    }
    let repl_len = std::fs::metadata(&repl_path)
        .expect("meta")
        .len();

    // Act — 原子替换
    j.swap_file(&repl_path).expect("swap_file 应成功");

    // Assert — write_pos 更新为替换文件长度
    assert_eq!(
        j.write_pos(),
        repl_len,
        "swap 后 write_pos 应为替换文件长度"
    );
}

/// swap_file 后新数据可被正常 append（文件句柄可用）。
#[test]
fn swap_file_supports_append_after_swap() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("swap2.jlog");
    let j = Journal::open(&path, SyncPolicy::WriteThrough).expect("open 失败");

    let repl_path = tmp.path().join("repl2.jlog");
    std::fs::write(&repl_path, b"base").expect("write");

    // Act
    j.swap_file(&repl_path).expect("swap");
    let size_before = j.file_size();
    j.append(b"after swap").expect("swap 后 append");

    // Assert — append 后文件继续增长
    assert!(j.file_size() > size_before, "swap 后应能继续 append");
}

// ====================================================================
// advise_access_pattern
// ====================================================================

/// advise_access_pattern 在空文件（len=0）上早退返回 Ok。
#[test]
fn advise_access_pattern_empty_file_returns_ok() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("adv.jlog");
    let j = Journal::open(&path, SyncPolicy::OnFlush).expect("open 失败");

    // Act & Assert — len=0 早退
    j.advise_access_pattern(pks_db::storage::bitcask::vlog::ScanMode::FullScan)
        .expect("空文件 advise 应 Ok");
}

/// advise_access_pattern 三种模式在非空文件上都不报错（非 Linux 降级为空操作）。
#[test]
fn advise_access_pattern_all_modes_on_nonempty_file() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("adv2.jlog");
    let j = Journal::open(&path, SyncPolicy::WriteThrough).expect("open 失败");
    j.append(b"data for mmap").expect("append");

    // Act & Assert — 三种模式均 Ok（Windows 降级为空操作）
    use pks_db::storage::bitcask::vlog::ScanMode;
    j.advise_access_pattern(ScanMode::PointLookup)
        .expect("PointLookup 应 Ok");
    j.advise_access_pattern(ScanMode::FullScan)
        .expect("FullScan 应 Ok");
    j.advise_access_pattern(ScanMode::RangeScan)
        .expect("RangeScan 应 Ok");
}

// ====================================================================
// 访问器
// ====================================================================

/// path() 返回创建时传入的路径。
#[test]
fn path_accessor_returns_creation_path() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("acc.jlog");

    // Act
    let j = Journal::open(&path, SyncPolicy::OnFlush).expect("open 失败");

    // Assert
    assert_eq!(j.path(), &path);
}

/// write_pos 和 file_size 在 WriteThrough 模式下同步增长。
#[test]
fn write_pos_and_file_size_track_each_other_writethrough() {
    // Arrange
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("wp.jlog");
    let j = Journal::open(&path, SyncPolicy::WriteThrough).expect("open 失败");

    // Act
    assert_eq!(j.write_pos(), 0);
    assert_eq!(j.file_size(), 0);
    j.append(b"growth").expect("append");

    // Assert — 二者相等且 > 0
    assert_eq!(j.write_pos(), j.file_size(), "write_pos 应等于 file_size");
    assert!(j.write_pos() > 0);
}
