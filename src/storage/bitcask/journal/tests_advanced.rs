/// Journal 子模块 — 高级功能测试
///
/// 覆盖日志压缩/swap_file、多种记录类型恢复、WAL 持久化、
/// Group commit 策略、多次 sync 循环、namespace 记录等场景。

#[cfg(test)]
mod tests {
    use super::super::{Journal, SyncPolicy};
    use crate::storage::bitcask::format;
    use std::sync::Arc;

    /// WAL 持久化验证：关闭后重新打开，数据仍可恢复
    #[test]
    fn test_wal_durability_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wal_durability.journal");

        {
            let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
            let p1 = format::encode_insert_payload(1, b"durable_key", b"durable_val", 0, false).unwrap();
            journal.append(&p1).unwrap();
            journal.sync().unwrap();
        }

        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 1);

        let r = format::decode_record(&records[0].0).unwrap();
        match r {
            format::Record::Insert { ns_id, key, value, .. } => {
                assert_eq!(ns_id, 1);
                assert_eq!(key, b"durable_key");
                assert_eq!(value, b"durable_val");
            }
            _ => panic!("expected Insert"),
        }
    }

    /// 日志恢复：多种记录类型混合写入后恢复扫描
    #[test]
    fn test_recovery_mixed_record_types() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed_records.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let p_insert = format::encode_insert_payload(1, b"ins_key", b"ins_val", 0, false).unwrap();
        let p_remove = format::encode_remove_payload(2, b"rm_key").unwrap();
        let p_ns = format::encode_namespace_payload(3, b"my_ns", &["f1".to_string()]);

        journal.append(&p_insert).unwrap();
        journal.append(&p_remove).unwrap();
        journal.append(&p_ns).unwrap();
        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 3);

        let r0 = format::decode_record(&records[0].0).unwrap();
        assert!(matches!(r0, format::Record::Insert { ns_id: 1, .. }));

        let r1 = format::decode_record(&records[1].0).unwrap();
        assert!(matches!(r1, format::Record::Remove { ns_id: 2, .. }));

        let r2 = format::decode_record(&records[2].0).unwrap();
        assert!(matches!(r2, format::Record::Namespace { ns_id: 3, .. }));
    }

    /// 日志压缩语义验证：swap_file 替换后内容正确
    #[test]
    fn test_log_compaction_swap_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("compact.journal");

        {
            let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
            for i in 0..5 {
                let key = format!("old_key_{}", i);
                let p = format::encode_insert_payload(1, key.as_bytes(), b"old_val", 0, false).unwrap();
                journal.append(&p).unwrap();
            }
            journal.sync().unwrap();
        }

        let compact_path = dir.path().join("compact_new.journal");
        {
            let compact_journal = Journal::open(&compact_path, SyncPolicy::OnFlush).unwrap();
            let p3 = format::encode_insert_payload(1, b"old_key_3", b"old_val", 0, false).unwrap();
            let p4 = format::encode_insert_payload(1, b"old_key_4", b"old_val", 0, false).unwrap();
            compact_journal.append(&p3).unwrap();
            compact_journal.append(&p4).unwrap();
            compact_journal.sync().unwrap();
        }

        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
        journal.swap_file(&compact_path).unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 2);
        let r0 = format::decode_record(&records[0].0).unwrap();
        match r0 {
            format::Record::Insert { key, .. } => assert_eq!(key, b"old_key_3"),
            _ => panic!("expected Insert"),
        }
    }

    /// Group commit 配置写入验证
    #[test]
    fn test_group_commit_policy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("group_commit.journal");
        let journal = Journal::open(
            &path,
            SyncPolicy::GroupCommit { max_batch: 4 },
        ).unwrap();

        for i in 0..8 {
            let key = format!("gc_{}", i);
            let p = format::encode_insert_payload(1, key.as_bytes(), b"v", 0, false).unwrap();
            journal.append(&p).unwrap();
        }
        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 8);
        for i in 0..8 {
            let r = format::decode_record(&records[i].0).unwrap();
            match r {
                format::Record::Insert { key, .. } => {
                    assert_eq!(key, format!("gc_{}", i).as_bytes());
                }
                _ => panic!("expected Insert"),
            }
        }
    }

    /// 多次 sync 循环后数据一致性
    #[test]
    fn test_multiple_sync_cycles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("multi_sync.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        for cycle in 0..5 {
            for i in 0..10 {
                let key = format!("c{}_k{}", cycle, i);
                let val = format!("c{}_v{}", cycle, i);
                let p = format::encode_insert_payload(cycle, key.as_bytes(), val.as_bytes(), 0, false).unwrap();
                journal.append(&p).unwrap();
            }
            journal.sync().unwrap();
        }

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 50);

        let first = format::decode_record(&records[0].0).unwrap();
        match first {
            format::Record::Insert { ns_id, key, .. } => {
                assert_eq!(ns_id, 0);
                assert_eq!(key, b"c0_k0");
            }
            _ => panic!("expected Insert"),
        }

        let last = format::decode_record(&records[49].0).unwrap();
        match last {
            format::Record::Insert { ns_id, key, .. } => {
                assert_eq!(ns_id, 4);
                assert_eq!(key, b"c4_k9");
            }
            _ => panic!("expected Insert"),
        }
    }

    /// Namespace 记录写入 journal 后正确恢复
    #[test]
    fn test_namespace_record_in_journal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ns_journal.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let p_ns = format::encode_namespace_payload(10, b"users", &["email".to_string(), "name".to_string()]);
        journal.append(&p_ns).unwrap();
        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 1);

        let r = format::decode_record(&records[0].0).unwrap();
        match r {
            format::Record::Namespace { ns_id, name, indexed_fields } => {
                assert_eq!(ns_id, 10);
                assert_eq!(name, b"users");
                assert_eq!(indexed_fields, vec!["email", "name"]);
            }
            _ => panic!("expected Namespace"),
        }
    }

    /// 多次 open 同一文件，追加写入数据不丢失
    #[test]
    fn test_reopen_and_append_continuity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reopen_append.journal");

        {
            let j = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
            for i in 0..3 {
                let key = format!("r1_k{}", i);
                let p = format::encode_insert_payload(1, key.as_bytes(), b"v", 0, false).unwrap();
                j.append(&p).unwrap();
            }
            j.sync().unwrap();
        }

        {
            let j = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
            for i in 0..2 {
                let key = format!("r2_k{}", i);
                let p = format::encode_insert_payload(2, key.as_bytes(), b"v", 0, false).unwrap();
                j.append(&p).unwrap();
            }
            j.sync().unwrap();
        }

        let j = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
        let records = j.recovery_scan().unwrap();
        assert_eq!(records.len(), 5);

        let r0 = format::decode_record(&records[0].0).unwrap();
        match r0 {
            format::Record::Insert { ns_id, key, .. } => {
                assert_eq!(ns_id, 1);
                assert_eq!(key, b"r1_k0");
            }
            _ => panic!("expected Insert"),
        }

        let r3 = format::decode_record(&records[3].0).unwrap();
        match r3 {
            format::Record::Insert { ns_id, key, .. } => {
                assert_eq!(ns_id, 2);
                assert_eq!(key, b"r2_k0");
            }
            _ => panic!("expected Insert"),
        }
    }

    /// batch append 大量条目后恢复正确
    #[test]
    fn test_batch_append_large_count() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large_batch.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let payloads: Vec<Vec<u8>> = (0..200)
            .map(|i| {
                let key = format!("lbk_{:04}", i);
                let val = format!("lbv_{:04}", i);
                format::encode_insert_payload(1, key.as_bytes(), val.as_bytes(), i as u64, false).unwrap()
            })
            .collect();

        let refs: Vec<&[u8]> = payloads.iter().map(|p| p.as_slice()).collect();
        let result = journal.append_batch(&refs).unwrap();
        assert_eq!(result.offsets.len(), 200);
        journal.sync().unwrap();

        let records = journal.recovery_scan().unwrap();
        assert_eq!(records.len(), 200);
        assert_eq!(records[0].0, payloads[0]);
        assert_eq!(records[199].0, payloads[199]);

        for i in 1..result.offsets.len() {
            assert!(result.offsets[i] > result.offsets[i - 1]);
        }
    }

    /// mmap read 边界：读取越界应返回错误
    #[test]
    fn test_read_at_out_of_bounds_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oob_read.journal");
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

        let result = journal.read_at(100, 10);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    }
}
