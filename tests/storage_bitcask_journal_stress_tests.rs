/// Journal 子模块 — 压力/并发/边界测试
///
/// 覆盖大量条目压力测试、并发写入安全、大 payload、
/// 多批次写入、read_zero_copy 慢速路径、文件大小单调增长等场景。
use pks_db::storage::bitcask::format;
use pks_db::storage::bitcask::journal::{Journal, SyncPolicy};
use std::sync::Arc;

/// 大量日志条目压力测试：写入 1000 条后恢复扫描全部正确
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_stress_many_entries() {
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
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_concurrent_writes() {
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
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_multiple_batches() {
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
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_large_payload() {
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
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_load_mmap() {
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
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_memory_mode_multiple_appends() {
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
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_read_zero_copy_slow_path() {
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
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_append_only_offsets_strictly_increasing() {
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
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_recovery_scan_empty_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("empty_recover.journal");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).unwrap();
    let records = journal.recovery_scan().unwrap();
    assert!(records.is_empty());
}

/// 小 payload 最小帧写入验证
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_minimum_payload_single_byte() {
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
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_mixed_single_and_batch_appends() {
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
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn test_file_size_monotonic_growth() {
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
