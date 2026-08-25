#![allow(clippy::cognitive_complexity)]
//! Journal WAL 模块测试
//!
//! 从 src/storage/bitcask/journal/tests_{basic,advanced,stress}.rs 迁移（铁律 16）。
//! 这 3 个原文件是孤儿（journal/mod.rs 未引用），从未被编译。
//! 迁移到 tests/ 后复活这些高质量测试，覆盖：
//! - 基础功能：append/scan/mmap/memory_mode/WriteThrough
//! - 高级场景：WAL 持久化、日志压缩、Group commit、多种记录类型恢复
//! - 压力/并发/边界：1000 条压力、多线程并发、大 payload、越界读

use pks_db::storage::bitcask::format;
use pks_db::storage::bitcask::journal::{Journal, SyncPolicy};
use std::sync::Arc;

// ========== 基础功能测试 ==========

#[test]
fn journal_append_and_scan() {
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
        format::Record::Insert {
            ns_id, key, value, ..
        } => {
            assert_eq!(ns_id, 1);
            assert_eq!(key, b"key1");
            assert_eq!(value, b"val1");
        }
        _ => panic!("expected Insert"),
    }
}

#[test]
fn journal_batch_append() {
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
fn journal_mmap_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mmap.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let payload = format::encode_insert_payload(1, b"test", b"data", 0, false).unwrap();
    let offset = journal.append(&payload).unwrap();
    journal.sync().unwrap();

    let read_back = journal.read_at(offset.get(), payload.len()).unwrap();
    assert_eq!(read_back, payload);
}

#[test]
fn journal_memory_mode() {
    let journal = Journal::open_memory().unwrap();
    let payload = format::encode_insert_payload(1, b"mem", b"test", 0, false).unwrap();
    let offset = journal.append(&payload).unwrap();

    let read_back = journal.read_at(offset.get(), payload.len()).unwrap();
    assert_eq!(read_back, payload);
}

#[test]
fn journal_write_through_policy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("writethrough.journal");
    let journal = Journal::open(&path, SyncPolicy::WriteThrough).unwrap();

    let p1 = format::encode_insert_payload(1, b"wt1", b"val1", 0, false).unwrap();
    let p2 = format::encode_insert_payload(1, b"wt2", b"val2", 0, false).unwrap();

    let off1 = journal.append(&p1).unwrap();
    let off2 = journal.append(&p2).unwrap();
    assert!(off1 < off2);

    let read1 = journal.read_at(off1.get(), p1.len()).unwrap();
    assert_eq!(read1, p1);

    let read2 = journal.read_at(off2.get(), p2.len()).unwrap();
    assert_eq!(read2, p2);

    let records = journal.recovery_scan().unwrap();
    assert_eq!(records.len(), 2);
}

#[test]
fn journal_multiple_appends_and_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("multi_recover.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let mut payloads = Vec::new();
    for i in 0..10u32 {
        let key = format!("key_{:04}", i);
        let val = format!("val_{:04}", i);
        let p = format::encode_insert_payload(1, key.as_bytes(), val.as_bytes(), i as u64, false)
            .unwrap();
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
fn journal_append_empty_payload() {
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
fn journal_read_zero_copy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("zero_copy.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let payload = format::encode_insert_payload(1, b"zc", b"data", 0, false).unwrap();
    let offset = journal.append(&payload).unwrap();
    journal.sync().unwrap();

    let result = journal
        .read_zero_copy(offset.get(), payload.len(), |slice| {
            assert_eq!(slice, &payload[..]);
            slice.to_vec()
        })
        .unwrap();
    assert_eq!(result, payload);
}

#[test]
fn journal_write_pos_tracking() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("write_pos.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
    assert_eq!(journal.write_pos(), 0);

    let p1 = format::encode_insert_payload(1, b"k1", b"v1", 0, false).unwrap();
    let off1 = journal.append(&p1).unwrap();
    journal.sync().unwrap();

    let pos_after_first = journal.write_pos();
    assert_eq!(
        pos_after_first,
        off1.get() + p1.len() as u64 + format::FRAME_CRC_SIZE as u64
    );

    let p2 = format::encode_insert_payload(1, b"k2", b"v2", 0, false).unwrap();
    let off2 = journal.append(&p2).unwrap();
    journal.sync().unwrap();

    assert!(off2 > off1);
    let pos_after_second = journal.write_pos();
    assert_eq!(
        pos_after_second,
        off2.get() + p2.len() as u64 + format::FRAME_CRC_SIZE as u64
    );
}

#[test]
fn journal_file_size_tracking() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file_size.journal");
    let journal = Journal::open(&path, SyncPolicy::WriteThrough).unwrap();
    assert_eq!(journal.file_size(), 0);

    let p1 = format::encode_insert_payload(1, b"sz1", b"v1", 0, false).unwrap();
    journal.append(&p1).unwrap();
    let size_after_1 = journal.file_size();
    assert!(size_after_1 > 0);
    assert_eq!(
        size_after_1,
        p1.len() as u64 + format::FRAME_OVERHEAD as u64
    );

    let p2 = format::encode_insert_payload(1, b"sz2", b"v2", 0, false).unwrap();
    journal.append(&p2).unwrap();
    let size_after_2 = journal.file_size();
    assert_eq!(
        size_after_2,
        size_after_1 + p2.len() as u64 + format::FRAME_OVERHEAD as u64
    );
}

#[test]
fn journal_batch_append_empty_list() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batch_empty.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
    let result = journal.append_batch(&[]).unwrap();
    assert!(result.offsets.is_empty());
}

#[test]
fn journal_path_accessor() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("path_test.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
    assert_eq!(journal.path(), &path);
    assert_eq!(journal.path().file_name().unwrap(), "path_test.journal");
}

// ========== 高级功能测试 ==========

/// WAL 持久化验证：关闭后重新打开，数据仍可恢复
#[test]
fn journal_wal_durability_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wal_durability.journal");

    {
        let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
        let p1 =
            format::encode_insert_payload(1, b"durable_key", b"durable_val", 0, false).unwrap();
        journal.append(&p1).unwrap();
        journal.sync().unwrap();
    }

    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
    let records = journal.recovery_scan().unwrap();
    assert_eq!(records.len(), 1);

    let r = format::decode_record(&records[0].0).unwrap();
    match r {
        format::Record::Insert {
            ns_id, key, value, ..
        } => {
            assert_eq!(ns_id, 1);
            assert_eq!(key, b"durable_key");
            assert_eq!(value, b"durable_val");
        }
        _ => panic!("expected Insert"),
    }
}

/// 日志恢复：多种记录类型混合写入后恢复扫描
#[test]
fn journal_recovery_mixed_record_types() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixed_records.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let p_insert = format::encode_insert_payload(1, b"ins_key", b"ins_val", 0, false).unwrap();
    let p_remove = format::encode_remove_payload(2, b"rm_key").unwrap();
    let p_ns = format::encode_namespace_payload(3, b"my_ns", &["f1".to_string()]).unwrap();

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
fn journal_log_compaction_swap_file() {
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
fn journal_group_commit_policy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("group_commit.journal");
    let journal = Journal::open(&path, SyncPolicy::GroupCommit { max_batch: 4 }).unwrap();

    for i in 0..8 {
        let key = format!("gc_{}", i);
        let p = format::encode_insert_payload(1, key.as_bytes(), b"v", 0, false).unwrap();
        journal.append(&p).unwrap();
    }
    journal.sync().unwrap();

    let records = journal.recovery_scan().unwrap();
    assert_eq!(records.len(), 8);
    for (i, record) in records.iter().enumerate() {
        let r = format::decode_record(&record.0).unwrap();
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
fn journal_multiple_sync_cycles() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("multi_sync.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    for cycle in 0..5 {
        for i in 0..10 {
            let key = format!("c{}_k{}", cycle, i);
            let val = format!("c{}_v{}", cycle, i);
            let p = format::encode_insert_payload(cycle, key.as_bytes(), val.as_bytes(), 0, false)
                .unwrap();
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
fn journal_namespace_record() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ns_journal.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let p_ns =
        format::encode_namespace_payload(10, b"users", &["email".to_string(), "name".to_string()])
            .unwrap();
    journal.append(&p_ns).unwrap();
    journal.sync().unwrap();

    let records = journal.recovery_scan().unwrap();
    assert_eq!(records.len(), 1);

    let r = format::decode_record(&records[0].0).unwrap();
    match r {
        format::Record::Namespace {
            ns_id,
            name,
            indexed_fields,
        } => {
            assert_eq!(ns_id, 10);
            assert_eq!(name, b"users");
            assert_eq!(indexed_fields, vec!["email", "name"]);
        }
        _ => panic!("expected Namespace"),
    }
}

/// 多次 open 同一文件，追加写入数据不丢失
#[test]
fn journal_reopen_and_append_continuity() {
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
fn journal_batch_append_large_count() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large_batch.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let payloads: Vec<Vec<u8>> = (0..200)
        .map(|i| {
            let key = format!("lbk_{:04}", i);
            let val = format!("lbv_{:04}", i);
            format::encode_insert_payload(1, key.as_bytes(), val.as_bytes(), i as u64, false)
                .unwrap()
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
fn journal_read_at_out_of_bounds_returns_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("oob_read.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let result = journal.read_at(100, 10);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
}

// ========== 压力/并发/边界测试 ==========

/// 大量日志条目压力测试：写入 1000 条后恢复扫描全部正确
#[test]
fn journal_stress_many_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stress.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let count = 1000;
    for i in 0..count {
        let key = format!("stress_{:06}", i);
        let val = format!("value_{:06}", i);
        let p = format::encode_insert_payload(1, key.as_bytes(), val.as_bytes(), i as u64, false)
            .unwrap();
        journal.append(&p).unwrap();
    }
    journal.sync().unwrap();

    let records = journal.recovery_scan().unwrap();
    assert_eq!(records.len(), count);

    let first = format::decode_record(&records[0].0).unwrap();
    match first {
        format::Record::Insert {
            key,
            value,
            expires_at,
            ..
        } => {
            assert_eq!(key, b"stress_000000");
            assert_eq!(value, b"value_000000");
            assert_eq!(expires_at, 0);
        }
        _ => panic!("expected Insert"),
    }

    let last = format::decode_record(&records[count - 1].0).unwrap();
    match last {
        format::Record::Insert {
            key,
            value,
            expires_at,
            ..
        } => {
            assert_eq!(key, b"stress_000999");
            assert_eq!(value, b"value_000999");
            assert_eq!(expires_at, 999);
        }
        _ => panic!("expected Insert"),
    }
}

/// 并发写入安全：多线程 append 不 panic（Mutex 保护）
#[test]
fn journal_concurrent_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("concurrent.journal");
    let journal = Arc::new(Journal::open(&path, SyncPolicy::OnFlush).unwrap());

    let mut handles = Vec::new();
    for t in 0..4 {
        let j = Arc::clone(&journal);
        handles.push(std::thread::spawn(move || {
            for i in 0..25 {
                let key = format!("t{}_k{}", t, i);
                let val = format!("t{}_v{}", t, i);
                let p = format::encode_insert_payload(1, key.as_bytes(), val.as_bytes(), 0, false)
                    .unwrap();
                j.append(&p).unwrap();
            }
        }));
    }

    for h in handles {
        h.join().unwrap();
    }

    journal.sync().unwrap();
    let records = journal.recovery_scan().unwrap();
    assert_eq!(records.len(), 100);
}

/// 多批次写入后恢复验证
#[test]
fn journal_multiple_batches() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("multi_batch.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let p1 = format::encode_insert_payload(1, b"b1", b"v1", 0, false).unwrap();
    let p2 = format::encode_insert_payload(1, b"b2", b"v2", 0, false).unwrap();
    let r1 = journal.append_batch(&[&p1, &p2]).unwrap();
    assert_eq!(r1.offsets.len(), 2);

    let p3 = format::encode_insert_payload(2, b"b3", b"v3", 0, false).unwrap();
    let p4 = format::encode_insert_payload(2, b"b4", b"v4", 0, false).unwrap();
    let p5 = format::encode_insert_payload(2, b"b5", b"v5", 0, false).unwrap();
    let r2 = journal.append_batch(&[&p3, &p4, &p5]).unwrap();
    assert_eq!(r2.offsets.len(), 3);

    assert!(r2.offsets[0] > r1.offsets[1]);
    journal.sync().unwrap();

    let records = journal.recovery_scan().unwrap();
    assert_eq!(records.len(), 5);
    assert_eq!(records[0].0, p1);
    assert_eq!(records[1].0, p2);
    assert_eq!(records[2].0, p3);
    assert_eq!(records[3].0, p4);
    assert_eq!(records[4].0, p5);
}

/// 大 payload 测试
#[test]
fn journal_large_payload() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large_payload.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let large_val = vec![0xABu8; 100 * 1024];
    let payload = format::encode_insert_payload(1, b"large_key", &large_val, 0, false).unwrap();
    let offset = journal.append(&payload).unwrap();
    journal.sync().unwrap();

    let read_back = journal.read_at(offset.get(), payload.len()).unwrap();
    assert_eq!(read_back, payload);
    assert_eq!(read_back.len(), payload.len());

    let records = journal.recovery_scan().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].0, payload);
}

/// load_mmap 测试
#[test]
fn journal_load_mmap() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("load_mmap.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let p = format::encode_insert_payload(1, b"lm", b"data", 0, false).unwrap();
    let offset = journal.append(&p).unwrap();
    journal.sync().unwrap();
    journal.ensure_mmap(offset.get() + p.len() as u64).unwrap();

    let mmap_state = journal.load_mmap();
    assert!(mmap_state.len > 0);

    let start = format::FRAME_HEADER_SIZE;
    let end = start + p.len();
    assert_eq!(&mmap_state.mmap[start..end], &p[..]);
}

/// 内存模式多次追加
#[test]
fn journal_memory_mode_multiple_appends() {
    let journal = Journal::open_memory().unwrap();

    let mut payloads = Vec::new();
    for i in 0..5u32 {
        let key = format!("mem_key_{}", i);
        let val = format!("mem_val_{}", i);
        let p = format::encode_insert_payload(1, key.as_bytes(), val.as_bytes(), 0, false).unwrap();
        let offset = journal.append(&p).unwrap();
        payloads.push((p, offset));
    }

    for (p, offset) in &payloads {
        let read_back = journal.read_at(offset.get(), p.len()).unwrap();
        assert_eq!(read_back, *p);
    }

    let records = journal.recovery_scan().unwrap();
    assert_eq!(records.len(), 5);
    for (i, (payload, _offset)) in records.iter().enumerate() {
        assert_eq!(*payload, payloads[i].0);
    }
}

/// read_zero_copy 慢速路径
#[test]
fn journal_read_zero_copy_slow_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("zc_slow.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let p1 = format::encode_insert_payload(1, b"first", b"v1", 0, false).unwrap();
    let _off1 = journal.append(&p1).unwrap();
    journal.sync().unwrap();

    let mmap_state = journal.load_mmap();
    let initial_len = mmap_state.len;
    drop(mmap_state);

    let p2 = format::encode_insert_payload(1, b"second", b"v2", 0, false).unwrap();
    let off2 = journal.append(&p2).unwrap();
    journal.sync().unwrap();

    let result = journal
        .read_zero_copy(off2.get(), p2.len(), |slice| slice.to_vec())
        .unwrap();
    assert_eq!(result, p2);

    let new_state = journal.load_mmap();
    assert!(new_state.len >= initial_len);
}

/// Append-only 语义：每次 append 返回严格递增偏移
#[test]
fn journal_append_only_offsets_strictly_increasing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("append_only.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let mut prev_offset = 0u64;
    for i in 0..50 {
        let key = format!("ao_key_{}", i);
        let val = format!("ao_val_{}", i);
        let p = format::encode_insert_payload(1, key.as_bytes(), val.as_bytes(), 0, false).unwrap();
        let offset = journal.append(&p).unwrap();
        assert!(
            offset > prev_offset,
            "offset {} not greater than {}",
            offset,
            prev_offset
        );
        prev_offset = offset.get();
    }
    journal.sync().unwrap();
}

/// 空日志文件的恢复扫描返回空结果
#[test]
fn journal_recovery_scan_empty_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("empty_recover.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
    let records = journal.recovery_scan().unwrap();
    assert!(records.is_empty());
}

/// 小 payload 最小帧写入验证
#[test]
fn journal_minimum_payload_single_byte() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("min_payload.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let tiny = b"x";
    let offset = journal.append(tiny).unwrap();
    journal.sync().unwrap();

    let read_back = journal.read_at(offset.get(), tiny.len()).unwrap();
    assert_eq!(read_back, tiny);

    let records = journal.recovery_scan().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].0, tiny);
    assert_eq!(records[0].1, offset);
}

/// 混合单条 append 和 batch append 交错写入
#[test]
fn journal_mixed_single_and_batch_appends() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixed_append.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();

    let p1 = format::encode_insert_payload(1, b"single1", b"v1", 0, false).unwrap();
    journal.append(&p1).unwrap();

    let p2 = format::encode_insert_payload(1, b"batch1", b"v2", 0, false).unwrap();
    let p3 = format::encode_insert_payload(1, b"batch2", b"v3", 0, false).unwrap();
    let batch_result = journal.append_batch(&[&p2, &p3]).unwrap();
    assert_eq!(batch_result.offsets.len(), 2);

    let p4 = format::encode_insert_payload(1, b"single2", b"v4", 0, false).unwrap();
    journal.append(&p4).unwrap();
    journal.sync().unwrap();

    let records = journal.recovery_scan().unwrap();
    assert_eq!(records.len(), 4);
    assert_eq!(records[0].0, p1);
    assert_eq!(records[1].0, p2);
    assert_eq!(records[2].0, p3);
    assert_eq!(records[3].0, p4);
}

/// 日志文件大小在多次 append+sync 后持续增长
#[test]
fn journal_file_size_monotonic_growth() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("monotonic_size.journal");
    let journal = Journal::open(&path, SyncPolicy::WriteThrough).unwrap();

    let mut prev_size = 0u64;
    for i in 0..20 {
        let key = format!("ms_{}", i);
        let p = format::encode_insert_payload(1, key.as_bytes(), b"v", 0, false).unwrap();
        journal.append(&p).unwrap();
        let cur_size = journal.file_size();
        assert!(
            cur_size > prev_size,
            "size {} not greater than {} at step {}",
            cur_size,
            prev_size,
            i
        );
        prev_size = cur_size;
    }
}
