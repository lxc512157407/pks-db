//! vlog/segment.rs 补测（基线 27%）：open/append/read/advise/discover

mod segment_tests {
    use crate::bitcask::vlog::segment::{discover_latest_segment, vlog_segment_path, ScanMode, VLogSegment};
    use std::path::Path;

    #[test]
    fn append_read_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seg0.vlog");
        let mut seg = VLogSegment::open(&path).expect("open 失败");

        let off1 = seg.append(b"value-one").expect("append 失败");
        let off2 = seg.append(b"v2").expect("append 失败");
        // append 返回 value 起始 offset（跳过 4B len 头）
        assert_eq!(off2, off1 + 4 + 9, "第二 value 应紧跟第一");

        seg.ensure_mmap(usize::MAX).expect("ensure_mmap 失败");
        let r1 = seg.read(off1, 9).expect("read 失败");
        assert_eq!(r1, b"value-one");
        let r2 = seg.read(off2, 2).expect("read 失败");
        assert_eq!(r2, b"v2");
    }

    #[test]
    fn advise_access_pattern_all_modes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("adv.vlog");
        let mut seg = VLogSegment::open(&path).unwrap();
        seg.append(b"x").unwrap();
        // 三种模式都不 panic（Windows 上部分 madvise 是 no-op）
        seg.advise_access_pattern(ScanMode::PointLookup).unwrap();
        seg.advise_access_pattern(ScanMode::FullScan).unwrap();
        seg.advise_access_pattern(ScanMode::RangeScan).unwrap();
    }

    #[test]
    fn segment_path_and_discover() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("pksdb.vlog");

        // 无 segment 时 discover 返回 0
        assert_eq!(discover_latest_segment(dir.path()), 0);

        // 建 segment 1、3 文件 → discover 应返回 3
        let p1 = vlog_segment_path(dir.path(), 1);
        let p3 = vlog_segment_path(dir.path(), 3);
        std::fs::write(&p1, b"").unwrap();
        std::fs::write(&p3, b"").unwrap();
        assert_eq!(discover_latest_segment(dir.path()), 3);
        assert!(p1.to_string_lossy().contains("1"));
        let _ = base;
    }

    #[test]
    fn open_memory_writes_without_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mem.vlog");
        let mut seg = VLogSegment::open_memory(&path).expect("open_memory 失败");
        let off = seg.append(b"mem-val").expect("append 失败");
        // 内存模式 append 后即可读（无需 flush）
        let r = seg.read(off, 7).expect("read 失败");
        assert_eq!(r, b"mem-val");
    }
}
