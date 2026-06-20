use super::*;
use std::sync::Arc;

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
