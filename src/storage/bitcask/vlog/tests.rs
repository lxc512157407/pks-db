use super::*;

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

    let value = vec![0xAB; 8192];
    let vref = vlog.append(&value).unwrap();

    assert_eq!(vref.segment_id, 0);
    assert_eq!(vref.value_len, 8192);
    assert_eq!(vlog.read(&vref).unwrap(), value);
}

#[test]
fn test_vlog_memory_mode() {
    let vlog = VLogManager::open_memory().unwrap();
    let value = vec![0xCD; 5000];
    let vref = vlog.append(&value).unwrap();

    assert_eq!(vlog.read(&vref).unwrap(), value);
}

#[test]
fn test_should_separate() {
    let vlog = VLogManager::open_memory().unwrap();

    assert!(!vlog.should_separate(100));
    assert!(!vlog.should_separate(4095));
    assert!(vlog.should_separate(4096));
    assert!(vlog.should_separate(10000));
}

#[test]
fn test_vlog_ref_decode_short_buffer() {
    assert!(VLogRef::decode(&[]).is_none());
    for len in 1..VLOG_REF_SIZE {
        let buf = vec![0u8; len];
        assert!(
            VLogRef::decode(&buf).is_none(),
            "len={len} should return None"
        );
    }
}

#[test]
fn test_vlog_ref_decode_exact_buffer() {
    let vref = VLogRef {
        segment_id: 7,
        offset: 999,
        value_len: 42,
    };
    let encoded = vref.encode();
    assert_eq!(encoded.len(), VLOG_REF_SIZE);

    let decoded = VLogRef::decode(&encoded).unwrap();
    assert_eq!(decoded, vref);

    let mut extended = encoded.to_vec();
    extended.push(0xFF);
    let decoded2 = VLogRef::decode(&extended).unwrap();
    assert_eq!(decoded2, vref);
}

#[test]
fn test_vlog_ref_edge_values() {
    let zero = VLogRef {
        segment_id: 0,
        offset: 0,
        value_len: 0,
    };
    let encoded = zero.encode();
    assert_eq!(encoded, [0u8; VLOG_REF_SIZE]);
    assert_eq!(VLogRef::decode(&encoded).unwrap(), zero);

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

#[test]
fn test_memory_mode_clear_all() {
    let vlog = VLogManager::open_memory().unwrap();
    let old_value = vec![0xAA; 2048];
    let _old_ref = vlog.append(&old_value).unwrap();

    vlog.clear_all().unwrap();

    let new_value = vec![0xBB; 3072];
    let new_ref = vlog.append(&new_value).unwrap();
    let read_back = vlog.read(&new_ref).unwrap();
    assert_eq!(read_back, new_value);
    assert_ne!(read_back, old_value);
}

#[test]
fn test_hot_cache_hit() {
    let vlog = VLogManager::open_memory().unwrap();
    let value = vec![0xCC; 4096];
    let vref = vlog.append(&value).unwrap();

    let read1 = vlog.read(&vref).unwrap();
    let read2 = vlog.read(&vref).unwrap();
    assert_eq!(read1, value);
    assert_eq!(read1, read2);
}

#[test]
fn test_append_zero_length_value() {
    let vlog = VLogManager::open_memory().unwrap();
    let vref = vlog.append(&[]).unwrap();

    assert_eq!(vref.value_len, 0);
    assert!(vlog.read(&vref).unwrap().is_empty());
}

#[test]
fn test_open_disabled() {
    let vlog = VLogManager::open_disabled().unwrap();
    let value = vec![0xDD; 512];
    let vref = vlog.append(&value).unwrap();

    assert_eq!(vlog.read(&vref).unwrap(), value);
    assert!(!vlog.should_separate(100));
    assert!(vlog.should_separate(8192));
}

#[test]
fn test_sync_memory_mode_no_panic() {
    let vlog = VLogManager::open_memory().unwrap();

    vlog.sync().unwrap();
    vlog.append(&vec![0xEE; 1024]).unwrap();
    vlog.sync().unwrap();
    vlog.sync().unwrap();
}
