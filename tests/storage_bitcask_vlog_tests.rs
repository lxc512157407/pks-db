use pks_db::storage::bitcask::vlog::*;
use std::sync::Arc;

#[test]
fn test_vlog_ref_encode_decode() {
    let vref = VLogRef {
        segment_id: 42,
        offset: 123456,
        value_len: 7890,
    };
    let encoded = vref.encode();
    let decoded = VLogRef::decode(&encoded).unwrap();
    assert_eq!(decoded, vref);
}

#[test]
fn test_vlog_append_and_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.pksdb");
    let vlog = VLogManager::open(&path).unwrap();

    let value = vec![0xAB; 8192]; // 8KB
    let vref = vlog.append(&value).unwrap();

    assert_eq!(vref.segment_id, 0);
    assert_eq!(vref.value_len, 8192);

    let read_back = vlog.read(&vref).unwrap();
    assert_eq!(read_back, value);
}

#[test]
fn test_vlog_memory_mode() {
    let vlog = VLogManager::open_memory().unwrap();

    let value = vec![0xCD; 5000];
    let vref = vlog.append(&value).unwrap();

    let read_back = vlog.read(&vref).unwrap();
    assert_eq!(read_back, value);
}

#[test]
fn test_should_separate() {
    let vlog = VLogManager::open_memory().unwrap();
    assert!(!vlog.should_separate(100));
    assert!(!vlog.should_separate(4095));
    assert!(vlog.should_separate(4096));
    assert!(vlog.should_separate(10000));
}

// ── VLogRef::decode with short buffer ──────────────────────────────

#[test]
fn test_vlog_ref_decode_short_buffer() {
    // 空 buffer
    assert!(VLogRef::decode(&[]).is_none());
    // 1~9 字节都应返回 None
    for len in 1..VLOG_REF_SIZE {
        let buf = vec![0u8; len];
        assert!(
            VLogRef::decode(&buf).is_none(),
            "len={len} should return None"
        );
    }
}

// ── VLogRef::decode with exact buffer ──────────────────────────────

#[test]
fn test_vlog_ref_decode_exact_buffer() {
    let vref = VLogRef {
        segment_id: 7,
        offset: 999,
        value_len: 42,
    };
    let encoded = vref.encode();
    assert_eq!(encoded.len(), VLOG_REF_SIZE);
    // decode 恰好 10 字节
    let decoded = VLogRef::decode(&encoded).unwrap();
    assert_eq!(decoded, vref);
    // decode 超过 10 字节也行（只看前 10 字节）
    let mut extended = encoded.to_vec();
    extended.push(0xFF);
    let decoded2 = VLogRef::decode(&extended).unwrap();
    assert_eq!(decoded2, vref);
}

// ── VLogRef edge values ────────────────────────────────────────────

#[test]
fn test_vlog_ref_edge_values() {
    // 全零
    let zero = VLogRef {
        segment_id: 0,
        offset: 0,
        value_len: 0,
    };
    let encoded = zero.encode();
    assert_eq!(encoded, [0u8; VLOG_REF_SIZE]);
    let decoded = VLogRef::decode(&encoded).unwrap();
    assert_eq!(decoded, zero);

    // 最大值
    let max = VLogRef {
        segment_id: u16::MAX,
        offset: u32::MAX,
        value_len: u32::MAX,
    };
    let encoded = max.encode();
    let decoded = VLogRef::decode(&encoded).unwrap();
    assert_eq!(decoded, max);
    assert_eq!(decoded.segment_id, u16::MAX);
    assert_eq!(decoded.offset, u32::MAX);
    assert_eq!(decoded.value_len, u32::MAX);
}

// ── Multiple appends ───────────────────────────────────────────────

#[test]
fn test_multiple_appends_and_reads() {
    let vlog = VLogManager::open_memory().unwrap();

    let values: Vec<Vec<u8>> = (0..5u8).map(|i| vec![i; 1024 * (i as usize + 1)]).collect();

    let refs: Vec<VLogRef> = values.iter().map(|v| vlog.append(v).unwrap()).collect();

    for (i, (vref, expected)) in refs.iter().zip(values.iter()).enumerate() {
        let read_back = vlog.read(vref).unwrap();
        assert_eq!(read_back, *expected, "value {i} mismatch");
        assert_eq!(vref.value_len as usize, expected.len());
    }
}

// ── Memory mode clear_all ──────────────────────────────────────────

#[test]
fn test_memory_mode_clear_all() {
    let vlog = VLogManager::open_memory().unwrap();

    // 追加一些数据
    let old_value = vec![0xAA; 2048];
    let _old_ref = vlog.append(&old_value).unwrap();

    // clear_all
    vlog.clear_all().unwrap();

    // clear 后旧 ref 应该读不到正确数据（segment 已换）
    // 但不应 panic

    // 追加新数据
    let new_value = vec![0xBB; 3072];
    let new_ref = vlog.append(&new_value).unwrap();
    let read_back = vlog.read(&new_ref).unwrap();
    assert_eq!(read_back, new_value);

    // 确认不是旧值
    assert_ne!(read_back, old_value);
}

// ── Hot cache ──────────────────────────────────────────────────────

#[test]
fn test_hot_cache_hit() {
    let vlog = VLogManager::open_memory().unwrap();

    let value = vec![0xCC; 4096];
    let vref = vlog.append(&value).unwrap();

    // 第一次读
    let read1 = vlog.read(&vref).unwrap();
    assert_eq!(read1, value);

    // 第二次读（应命中缓存）
    let read2 = vlog.read(&vref).unwrap();
    assert_eq!(read2, value);

    // 两次结果一致
    assert_eq!(read1, read2);
}

// ── Append zero-length value ───────────────────────────────────────

#[test]
fn test_append_zero_length_value() {
    let vlog = VLogManager::open_memory().unwrap();

    let empty: &[u8] = &[];
    let vref = vlog.append(empty).unwrap();
    assert_eq!(vref.value_len, 0);

    // 读回空值
    let read_back = vlog.read(&vref).unwrap();
    assert!(read_back.is_empty());
}

// ── VLogManager::open_disabled ─────────────────────────────────────

#[test]
fn test_open_disabled() {
    let vlog = VLogManager::open_disabled().unwrap();

    // 应该是有效的 manager，支持 append 和 read
    let value = vec![0xDD; 512];
    let vref = vlog.append(&value).unwrap();
    let read_back = vlog.read(&vref).unwrap();
    assert_eq!(read_back, value);

    // should_separate 也能正常工作
    assert!(!vlog.should_separate(100));
    assert!(vlog.should_separate(8192));
}

// ── VLogManager::sync on memory mode ───────────────────────────────

#[test]
fn test_sync_memory_mode_no_panic() {
    let vlog = VLogManager::open_memory().unwrap();

    // 空 sync
    vlog.sync().unwrap();

    // 追加后 sync
    let value = vec![0xEE; 1024];
    vlog.append(&value).unwrap();
    vlog.sync().unwrap();

    // 多次 sync
    vlog.sync().unwrap();
}

// ── Multiple memory managers isolation ─────────────────────────────

#[test]
fn test_multiple_memory_managers_isolation() {
    let vlog1 = VLogManager::open_memory().unwrap();
    let vlog2 = VLogManager::open_memory().unwrap();

    let value1 = vec![0x11; 1024];
    let value2 = vec![0x22; 2048]; // 不同长度，便于区分

    let ref1 = vlog1.append(&value1).unwrap();
    let ref2 = vlog2.append(&value2).unwrap();

    // 各自读取自己的数据
    assert_eq!(vlog1.read(&ref1).unwrap(), value1);
    assert_eq!(vlog2.read(&ref2).unwrap(), value2);

    // 两个 manager 的 base_path 不同 - 私有字段，无法测试
    // assert_ne!(vlog1.base_path, vlog2.base_path);

    // 两个 manager 各自 clear_all 互不影响
    vlog1.clear_all().unwrap();
    // vlog2 的数据仍然可读
    assert_eq!(vlog2.read(&ref2).unwrap(), value2);
}

// ── SEPARATION_THRESHOLD boundary ──────────────────────────────────

#[test]
fn test_separation_threshold_boundary() {
    let vlog = VLogManager::open_memory().unwrap();

    assert!(!vlog.should_separate(SEPARATION_THRESHOLD - 1)); // 4095
    assert!(vlog.should_separate(SEPARATION_THRESHOLD)); // 4096
    assert!(vlog.should_separate(SEPARATION_THRESHOLD + 1)); // 4097

    // 恰好阈值的 value 能正常 append/read
    let value_at = vec![0xAA; SEPARATION_THRESHOLD];
    let ref_at = vlog.append(&value_at).unwrap();
    assert_eq!(ref_at.value_len as usize, SEPARATION_THRESHOLD);
    assert_eq!(vlog.read(&ref_at).unwrap(), value_at);

    // 恰好阈值-1 的 value 也能正常 append/read
    let value_below = vec![0xBB; SEPARATION_THRESHOLD - 1];
    let ref_below = vlog.append(&value_below).unwrap();
    assert_eq!(ref_below.value_len as usize, SEPARATION_THRESHOLD - 1);
    assert_eq!(vlog.read(&ref_below).unwrap(), value_below);
}

// ── Large value append (1MB) ───────────────────────────────────────

#[test]
fn test_large_value_append_1mb() {
    let vlog = VLogManager::open_memory().unwrap();

    // 1MB value
    let size = 1024 * 1024;
    let value: Vec<u8> = (0..size).map(|i| (i % 256) as u8).collect();
    let vref = vlog.append(&value).unwrap();

    assert_eq!(vref.value_len as usize, size);

    let read_back = vlog.read(&vref).unwrap();
    assert_eq!(read_back.len(), size);
    assert_eq!(read_back, value);
}

// ── Small value: data integrity after append/read ──────────────────

#[test]
fn test_small_value_put_get() {
    let vlog = VLogManager::open_memory().unwrap();

    // 远小于阈值的 value
    let small = vec![0x55; 128];
    let vref = vlog.append(&small).unwrap();
    assert_eq!(vref.value_len as usize, 128);

    let read_back = vlog.read(&vref).unwrap();
    assert_eq!(read_back, small);
}

// ── Many small appends sequential read ─────────────────────────────

#[test]
fn test_many_small_appends_sequential_read() {
    let vlog = VLogManager::open_memory().unwrap();

    let count = 50;
    let refs: Vec<VLogRef> = (0..count)
        .map(|i| {
            let value = vec![i as u8; 64];
            vlog.append(&value).unwrap()
        })
        .collect();

    for (i, vref) in refs.iter().enumerate() {
        let expected = vec![i as u8; 64];
        let read_back = vlog.read(vref).unwrap();
        assert_eq!(read_back, expected, "value {i} mismatch");
    }
}

// ── Large value many appends sequential read ───────────────────────

#[test]
fn test_large_value_many_appends_sequential_read() {
    let vlog = VLogManager::open_memory().unwrap();

    let count = 10;
    let refs: Vec<VLogRef> = (0..count)
        .map(|i| {
            // 每个 8KB，超过分离阈值
            let value = vec![i as u8; 8192];
            vlog.append(&value).unwrap()
        })
        .collect();

    for (i, vref) in refs.iter().enumerate() {
        let expected = vec![i as u8; 8192];
        let read_back = vlog.read(vref).unwrap();
        assert_eq!(read_back, expected, "large value {i} mismatch");
        assert_eq!(vref.value_len, 8192);
    }
}

// ── Special characters value ───────────────────────────────────────

#[test]
fn test_special_characters_value() {
    let vlog = VLogManager::open_memory().unwrap();

    // 包含换行、制表、null、emoji、中文
    let special = "hello\nworld\t\0🚀🦀数据链路\u{1F600}".as_bytes().to_vec();
    let vref = vlog.append(&special).unwrap();
    assert_eq!(vref.value_len as usize, special.len());

    let read_back = vlog.read(&vref).unwrap();
    assert_eq!(read_back, special);
}

// ── Binary data value ──────────────────────────────────────────────

#[test]
fn test_binary_data_value() {
    let vlog = VLogManager::open_memory().unwrap();

    // 全范围二进制模式 0x00..0xFF 循环
    let binary: Vec<u8> = (0..=255).cycle().take(1024).collect();
    let vref = vlog.append(&binary).unwrap();
    assert_eq!(vref.value_len as usize, 1024);

    let read_back = vlog.read(&vref).unwrap();
    assert_eq!(read_back, binary);
}

// ── Stress test: many KV pairs ─────────────────────────────────────

#[test]
fn test_stress_many_kv_pairs() {
    let vlog = VLogManager::open_memory().unwrap();

    let count = 200;
    let mut refs = Vec::with_capacity(count);

    for i in 0..count {
        let size = 512 + (i % 10) * 256;
        let value: Vec<u8> = (0..size).map(|b| ((b + i) % 256) as u8).collect();
        let vref = vlog.append(&value).unwrap();
        refs.push((vref, value));
    }

    for (i, (vref, expected)) in refs.iter().enumerate() {
        let read_back = vlog.read(vref).unwrap();
        assert_eq!(read_back, *expected, "stress value {i} mismatch");
        assert_eq!(vref.value_len as usize, expected.len());
    }
}

// ── Value size diversity ───────────────────────────────────────────

#[test]
fn test_value_size_diversity() {
    let vlog = VLogManager::open_memory().unwrap();

    // 从 1B 到 32KB 的各种大小
    let sizes: Vec<usize> = vec![
        1, 2, 3, 7, 15, 16, 31, 32, 63, 64, 127, 128, 255, 256, 511, 512, 1023, 1024, 2048, 4095,
        4096, 4097, 8192, 16384, 32768,
    ];

    let refs: Vec<(usize, VLogRef)> = sizes
        .iter()
        .map(|&size| {
            let value = vec![0xAB; size];
            let vref = vlog.append(&value).unwrap();
            (size, vref)
        })
        .collect();

    for (size, vref) in refs {
        let read_back = vlog.read(&vref).unwrap();
        assert_eq!(read_back.len(), size, "size {size} len mismatch");
        assert!(
            read_back.iter().all(|&b| b == 0xAB),
            "size {size} content mismatch"
        );
    }
}

// ── Segment isolation with file-based mode ─────────────────────────

#[test]
fn test_segment_isolation_file_based() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("isolation.pksdb");
    let vlog = VLogManager::open(&path).unwrap();

    let value1 = vec![0x11; 4096];
    let value2 = vec![0x22; 4096];

    let ref1 = vlog.append(&value1).unwrap();
    let ref2 = vlog.append(&value2).unwrap();

    assert_eq!(ref1.segment_id, ref2.segment_id);
    assert_eq!(vlog.read(&ref1).unwrap(), value1);
    assert_eq!(vlog.read(&ref2).unwrap(), value2);
}

// ── Zero-length value append and read roundtrip ────────────────────

#[test]
fn test_zero_length_value_roundtrip() {
    let vlog = VLogManager::open_memory().unwrap();

    // 先追加正常值
    let normal = vec![0xFF; 512];
    let ref_normal = vlog.append(&normal).unwrap();

    // 追加空值
    let empty: Vec<u8> = vec![];
    let ref_empty = vlog.append(&empty).unwrap();
    assert_eq!(ref_empty.value_len, 0);

    // 再追加正常值
    let normal2 = vec![0x01; 512];
    let ref_normal2 = vlog.append(&normal2).unwrap();

    // 三个都能正确读回
    assert_eq!(vlog.read(&ref_normal).unwrap(), normal);
    assert!(vlog.read(&ref_empty).unwrap().is_empty());
    assert_eq!(vlog.read(&ref_normal2).unwrap(), normal2);
}

// ── Concurrent read/write safety ───────────────────────────────────

#[test]
fn test_concurrent_read_write() {
    use std::thread;

    let vlog = Arc::new(VLogManager::open_memory().unwrap());
    let writer_count = 4;
    let writes_per_thread = 50;
    let mut handles = Vec::new();

    // 并发写入
    for t in 0..writer_count {
        let vlog = Arc::clone(&vlog);
        handles.push(thread::spawn(move || {
            let mut refs = Vec::new();
            for i in 0..writes_per_thread {
                let value = vec![(t * 100 + i) as u8; 1024];
                let vref = vlog.append(&value).unwrap();
                refs.push((vref, value));
            }
            refs
        }));
    }

    let all_refs: Vec<Vec<(VLogRef, Vec<u8>)>> =
        handles.into_iter().map(|h| h.join().unwrap()).collect();

    // 并发读取验证
    let mut read_handles = Vec::new();
    for refs in all_refs {
        let vlog = Arc::clone(&vlog);
        read_handles.push(thread::spawn(move || {
            for (vref, expected) in refs {
                let read_back = vlog.read(&vref).unwrap();
                assert_eq!(read_back, expected);
            }
        }));
    }

    for h in read_handles {
        h.join().unwrap();
    }
}

// ── Large value content verification (pattern-based) ───────────────

#[test]
fn test_large_value_content_verification() {
    let vlog = VLogManager::open_memory().unwrap();

    // 16KB pattern-based value
    let size = 16 * 1024;
    let value: Vec<u8> = (0..size).map(|i| (i ^ (i >> 8)) as u8).collect();
    let vref = vlog.append(&value).unwrap();

    assert_eq!(vref.value_len as usize, size);

    let read_back = vlog.read(&vref).unwrap();
    assert_eq!(read_back, value);
    // 验证内容不是全零
    assert!(read_back.iter().any(|&b| b != 0));
}

// ── Out-of-bounds VLogRef read returns error ───────────────────────

#[test]
fn test_read_out_of_bounds_vlogref() {
    let vlog = VLogManager::open_memory().unwrap();

    // 写入一条数据
    let value = vec![0x42; 256];
    let vref = vlog.append(&value).unwrap();

    // 构造一个超出文件范围的 VLogRef
    let bad_ref = VLogRef {
        segment_id: vref.segment_id,
        offset: vref.offset + 1024 * 1024, // 远超实际写入位置
        value_len: 128,
    };
    let result = vlog.read(&bad_ref);
    assert!(result.is_err());
}
