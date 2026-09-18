//! journal/types.rs 补测（plan41.1 P1，2026-09-18）
//!
//! 缺口出处：9/12 llvm-cov 基线 types.rs 42.53%——Allocated/DurableOffset
//! typestate 运算与 JournalWriter::flush_batch 主路径零覆盖。

use super::types::JournalWriter;
use super::{AllocatedOffset, DurableOffset};
use std::io::Write;

// ── AllocatedOffset typestate ─────────────────────────────────────────

#[test]
fn allocated_offset_ops() {
    let a = AllocatedOffset::new(100);
    assert_eq!(a.get(), 100);
    assert_eq!(*a, 100u64, "Deref");
    assert_eq!(a + 10, AllocatedOffset::new(110), "Add");
    assert_eq!(a - 40, AllocatedOffset::new(60), "Sub");
    assert_eq!(format!("{a}"), "100", "Display");
    assert!(a == 100u64, "PartialEq<u64>");
    assert!(!(a == 101u64));
    assert_eq!(a.partial_cmp(&100u64), Some(std::cmp::Ordering::Equal));
    assert_eq!(a.partial_cmp(&200u64), Some(std::cmp::Ordering::Less));
    assert_eq!(a.partial_cmp(&1u64), Some(std::cmp::Ordering::Greater));
    let raw: u64 = a.into();
    assert_eq!(raw, 100, "From<AllocatedOffset> for u64");
    // 派生序：同值相等、按内部值比较
    assert_eq!(a, AllocatedOffset::new(100));
    assert!(a < AllocatedOffset::new(101));
}

// ── DurableOffset typestate ───────────────────────────────────────────

#[test]
fn durable_offset_ops() {
    let d = DurableOffset::new(7);
    assert_eq!(d.get(), 7);
    assert_eq!(*d, 7u64);
    assert_eq!(d + 3, DurableOffset::new(10));
    assert_eq!(d - 7, DurableOffset::new(0));
    assert_eq!(format!("{d}"), "7");
    assert!(d == 7u64);
    assert_eq!(d.partial_cmp(&7u64), Some(std::cmp::Ordering::Equal));
    let raw: u64 = d.into();
    assert_eq!(raw, 7);
    assert_eq!(d, DurableOffset::new(7));
    assert!(d <= DurableOffset::new(7));
}

// ── JournalWriter ─────────────────────────────────────────────────────

/// new 从文件现有长度初始化 write_pos；空缓冲 flush 是 no-op
#[test]
fn writer_new_picks_up_existing_size_and_empty_flush_noop() {
    let dir = tempfile::Builder::new()
        .prefix("pks_jw_new")
        .tempdir()
        .expect("tempdir");
    let path = dir.path().join("w.journal");
    std::fs::write(&path, [0u8; 128]).expect("seed file");

    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .expect("open");
    let mut w = JournalWriter::new(file);
    assert_eq!(w.write_pos, 128, "write_pos 应等于文件现有长度");
    assert_eq!(w.batch_max_bytes, 256 * 1024);
    assert_eq!(w.batch_max_count, 1024);
    assert_eq!(w.flush_interval_ms, 10);

    // 空缓冲：flush 直接 Ok，write_pos 不动
    w.flush_batch().expect("empty flush");
    assert_eq!(w.write_pos, 128);
}

/// flush_batch：缓冲整体落盘、write_pos 精确推进、缓冲清空
#[test]
fn flush_batch_writes_and_advances_pos() {
    let dir = tempfile::Builder::new()
        .prefix("pks_jw_flush")
        .tempdir()
        .expect("tempdir");
    let path = dir.path().join("w.journal");
    let file = std::fs::File::create(&path).expect("create");
    let mut w = JournalWriter::new(file);

    w.batch_buf.extend_from_slice(b"hello-journal");
    w.batch_count = 1;
    w.flush_batch().expect("flush");

    assert_eq!(w.write_pos, 13, "write_pos 推进缓冲长度");
    assert!(w.batch_buf.is_empty(), "flush 后缓冲清空");
    assert_eq!(w.batch_count, 0);

    let on_disk = std::fs::read(&path).expect("read back");
    assert_eq!(&on_disk[..], b"hello-journal");

    // 二次 flush（缓冲空）不再增长文件
    w.flush_batch().expect("second flush");
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 13);
}

/// 溢出守卫：write_pos 逼近 u64::MAX 时 flush 报 InvalidData，不写坏文件
#[test]
fn flush_batch_overflow_returns_err() {
    let dir = tempfile::Builder::new()
        .prefix("pks_jw_ovf")
        .tempdir()
        .expect("tempdir");
    let path = dir.path().join("w.journal");
    let file = std::fs::File::create(&path).expect("create");
    let mut w = JournalWriter::new(file);
    w.write_pos = u64::MAX - 3;
    w.batch_buf.extend_from_slice(&[1u8; 10]);
    let err = w.flush_batch().expect_err("应报溢出");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    w.batch_buf.clear();
    drop(w);
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 0, "溢出路径不落盘");
}

/// Writer 落盘字节与 std Write 语义一致（write_all + flush）
#[test]
fn writer_file_write_semantics() {
    let dir = tempfile::Builder::new()
        .prefix("pks_jw_stdwrite")
        .tempdir()
        .expect("tempdir");
    let path = dir.path().join("w.journal");
    let mut f = std::fs::File::create(&path).expect("create");
    f.write_all(b"abc").expect("write");
    f.flush().expect("flush");
    drop(f);
    assert_eq!(std::fs::read(&path).unwrap(), b"abc");
}
