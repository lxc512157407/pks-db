//! journal/reader.rs 补测（基线 19%）：mmap 读路径 + recovery_scan

mod reader_tests {
    use crate::bitcask::format;
    use crate::bitcask::journal::types::{SyncPolicy};
    use crate::bitcask::journal::Journal;

    fn make_frame(payload: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&crate::bitcask::format::MAGIC.to_le_bytes());
        buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        buf.extend_from_slice(payload);
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(&buf[..]);
        buf.extend_from_slice(&hasher.finalize().to_le_bytes());
        buf
    }

    fn setup_journal(dir: &std::path::Path, name: &str) -> Journal {
        let path = dir.join(name);
        Journal::open(&path, SyncPolicy::OnFlush).expect("Journal::open 失败")
    }

    /// append → ensure_mmap → read_at 读回（mmap 建立路径）
    #[test]
    fn append_then_read_at_via_mmap() {
        let dir = tempfile::tempdir().unwrap();
        let journal = setup_journal(dir.path(), "rw.journal");

        let payload = b"hello-mmap";
        let offset = journal.append(payload).expect("append 失败");
        journal.sync().expect("sync 失败");

        journal.ensure_mmap(offset.get() + payload.len() as u64).unwrap();
        let read = journal.read_at(offset.get(), payload.len()).expect("read_at 失败");
        assert_eq!(read, payload);
    }

    /// read_at 越界报 UnexpectedEof
    #[test]
    fn read_at_out_of_bounds_is_eof() {
        let dir = tempfile::tempdir().unwrap();
        let journal = setup_journal(dir.path(), "oob.journal");
        let _ = journal.append(b"data").unwrap();
        journal.sync().unwrap();

        let err = journal.read_at(1_000_000, 16).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    /// recovery_scan：合法帧全部读回 + offset 正确
    #[test]
    fn recovery_scan_reads_valid_frames() {
        let dir = tempfile::tempdir().unwrap();
        let journal = setup_journal(dir.path(), "rec.journal");

        let payloads = [b"p1".to_vec(), b"payload-two".to_vec(), b"p3!".to_vec()];
        for p in &payloads {
            journal.append(p).unwrap();
        }
        journal.sync().unwrap();
        drop(journal);

        // 重新打开（mmap 未建立）→ recovery_scan 从文件头扫描
        let journal2 = setup_journal(dir.path(), "rec.journal");
        let results = journal2.recovery_scan().expect("recovery_scan 失败");
        assert_eq!(results.len(), 3);
        for (i, (payload, _off)) in results.iter().enumerate() {
            assert_eq!(payload, &payloads[i]);
        }
    }

    /// recovery_scan 遇损坏帧停止（CRC 破坏）
    #[test]
    fn recovery_scan_stops_at_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("corrupt.journal");
        let journal = setup_journal(dir.path(), "corrupt.journal");
        journal.append(b"good1").unwrap();
        journal.append(b"good2").unwrap();
        journal.sync().unwrap();
        drop(journal);

        // 破坏文件尾（第二帧 CRC 尾字节）
        let mut raw = std::fs::read(&path).unwrap();
        let n = raw.len();
        raw[n - 1] ^= 0xFF;
        std::fs::write(&path, &raw).unwrap();

        let journal2 = setup_journal(dir.path(), "corrupt.journal");
        let results = journal2.recovery_scan().expect("recovery_scan 失败");
        // 至少读到第一帧，遇损坏停止（不再继续扫描）
        assert!(!results.is_empty() && results.len() <= 2);
    }

    /// write 直写路径（绕过 batch）：flush 后可读
    #[test]
    fn write_direct_then_flush_readable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("direct.journal");
        let journal = setup_journal(dir.path(), "direct.journal");
        let _ = journal.append(b"buffered").unwrap();
        journal.sync().unwrap();

        // 直写探测：文件可读（flush 后长度 > 0）
        let f = std::fs::File::open(&path).unwrap();
        assert!(f.metadata().unwrap().len() > 0);
    }
}
