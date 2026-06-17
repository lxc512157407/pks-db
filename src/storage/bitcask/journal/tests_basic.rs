/// Journal 子模块 — 基础功能测试
///
/// 覆盖单条追加、批量追加、mmap 读取、内存模式、WriteThrough 策略等基础场景。

#[cfg(test)]
mod tests {
    use super::super::{Journal, SyncPolicy};
    use crate::storage::bitcask::format;

    #[test]
    fn test_append_and_scan() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let p1 = format::encode_insert_payload(1, b"key1", b"val1", 0, false).unwrap();
        let p2 = format::encode_insert_payload(1, b"key2", b"val2", 0, false).unwrap();
        let p3 = format::encode_insert_payload(2, b"key3", b"val3", 100, false).unwrap();

        journal.append(&p1).unwrap();
        journal.append(&p2).unwrap();
        journal.append(&p3).unwrap();
        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 3);

        let r1 = format::decode_record(&records[0].0).unwrap();
        match r1 {
            format::Record::Insert { ns_id, key, value, .. } => {
                assert_eq!(ns_id, 1);
                assert_eq!(key, b"key1");
                assert_eq!(value, b"val1");
            }
            _ => panic!("expected Insert"),
        }
    }

    #[test]
    fn test_batch_append() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("batch.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let p1 = format::encode_insert_payload(1, b"k1", b"v1", 0, false).unwrap();
        let p2 = format::encode_insert_payload(1, b"k2", b"v2", 0, false).unwrap();

        let result = journal.append_batch(&[&p1, &p2]).unwrap();
        assert_eq!(result.offsets.len(), 2);
        assert!(result.offsets[0] < result.offsets[1]);
    }

    #[test]
    fn test_mmap_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mmap.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let payload = format::encode_insert_payload(1, b"test", b"data", 0, false).unwrap();
        let offset = journal.append(&payload).unwrap();
        journal.sync().unwrap();

        let read_back = journal.read_at(offset, payload.len()).unwrap();
        assert_eq!(read_back, payload);
    }

    #[test]
    fn test_memory_mode() {
        let journal = Journal::open_memory().unwrap();
        let payload = format::encode_insert_payload(1, b"mem", b"test", 0, false).unwrap();
        let offset = journal.append(&payload).unwrap();

        let read_back = journal.read_at(offset, payload.len()).unwrap();
        assert_eq!(read_back, payload);
    }

    #[test]
    fn test_write_through_policy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("writethrough.journal");
        let journal = Journal::open(&path, SyncPolicy::WriteThrough).unwrap();

        let p1 = format::encode_insert_payload(1, b"wt1", b"val1", 0, false).unwrap();
        let p2 = format::encode_insert_payload(1, b"wt2", b"val2", 0, false).unwrap();

        let off1 = journal.append(&p1).unwrap();
        let off2 = journal.append(&p2).unwrap();
        assert!(off1 < off2);

        let read1 = journal.read_at(off1, p1.len()).unwrap();
        assert_eq!(read1, p1);

        let read2 = journal.read_at(off2, p2.len()).unwrap();
        assert_eq!(read2, p2);

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 2);
    }

    #[test]
    fn test_multiple_appends_and_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("multi_recover.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let mut payloads = Vec::new();
        for i in 0..10u32 {
            let key = format!("key_{:04}", i);
            let val = format!("val_{:04}", i);
            let p = format::encode_insert_payload(1, key.as_bytes(), val.as_bytes(), i as u64, false).unwrap();
            journal.append(&p).unwrap();
            payloads.push(p);
        }
        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 10);
        for (i, (payload, _offset)) in records.iter().enumerate() {
            assert_eq!(*payload, payloads[i]);
        }
    }

    #[test]
    fn test_append_empty_payload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty_payload.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let offset = journal.append(b"").unwrap();
        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].0, b"");
        assert_eq!(records[0].1, offset);
    }

    #[test]
    fn test_read_zero_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zero_copy.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let payload = format::encode_insert_payload(1, b"zc", b"data", 0, false).unwrap();
        let offset = journal.append(&payload).unwrap();
        journal.sync().unwrap();

        let result = journal.read_zero_copy(offset, payload.len(), |slice| {
            assert_eq!(slice, &payload[..]);
            slice.to_vec()
        }).unwrap();
        assert_eq!(result, payload);
    }

    #[test]
    fn test_write_pos_tracking() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("write_pos.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
        assert_eq!(journal.write_pos(), 0);

        let p1 = format::encode_insert_payload(1, b"k1", b"v1", 0, false).unwrap();
        let off1 = journal.append(&p1).unwrap();
        journal.sync().unwrap();

        let pos_after_first = journal.write_pos();
        assert_eq!(pos_after_first, off1 + p1.len() as u64 + format::FRAME_CRC_SIZE as u64);

        let p2 = format::encode_insert_payload(1, b"k2", b"v2", 0, false).unwrap();
        let off2 = journal.append(&p2).unwrap();
        journal.sync().unwrap();

        assert!(off2 > off1);
        let pos_after_second = journal.write_pos();
        assert_eq!(pos_after_second, off2 + p2.len() as u64 + format::FRAME_CRC_SIZE as u64);
    }

    #[test]
    fn test_file_size_tracking() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file_size.journal");
        let journal = Journal::open(&path, SyncPolicy::WriteThrough).unwrap();
        assert_eq!(journal.file_size(), 0);

        let p1 = format::encode_insert_payload(1, b"sz1", b"v1", 0, false).unwrap();
        journal.append(&p1).unwrap();
        let size_after_1 = journal.file_size();
        assert!(size_after_1 > 0);
        assert_eq!(size_after_1, p1.len() as u64 + format::FRAME_OVERHEAD as u64);

        let p2 = format::encode_insert_payload(1, b"sz2", b"v2", 0, false).unwrap();
        journal.append(&p2).unwrap();
        let size_after_2 = journal.file_size();
        assert_eq!(size_after_2, size_after_1 + p2.len() as u64 + format::FRAME_OVERHEAD as u64);
    }

    #[test]
    fn test_batch_append_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("batch_empty.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
        let result = journal.append_batch(&[]).unwrap();
        assert!(result.offsets.is_empty());
    }

    #[test]
    fn test_path_accessor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("path_test.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
        assert_eq!(journal.path(), &path);
        assert_eq!(journal.path().file_name().unwrap(), "path_test.journal");
    }
}
