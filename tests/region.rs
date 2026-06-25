/// Region 分区测试
///
/// 覆盖 RegionManager 的 region 文件发现、记录指针打包/解包、
/// key zone map 元数据、seal 状态等
use pks_db::storage::bitcask::format::{Record, decode_record, encode_insert_payload};
use pks_db::storage::bitcask::journal::SyncPolicy;
use pks_db::storage::bitcask::region::{
    RegionManager, RegionState, pack_record_ptr, unpack_record_ptr,
};

#[test]
fn test_pack_record_ptr_roundtrip() {
    // region 0, offset 0
    let ptr = pack_record_ptr(0, 0);
    assert_eq!(unpack_record_ptr(ptr), (0, 0));

    // region 42, offset 123456
    let ptr = pack_record_ptr(42, 123456);
    assert_eq!(unpack_record_ptr(ptr), (42, 123456));

    // region 65535, offset max 48-bit
    let max_offset = (1u64 << 48) - 1;
    let ptr = pack_record_ptr(65535, max_offset);
    assert_eq!(unpack_record_ptr(ptr), (65535, max_offset));
}

#[test]
fn test_region_append_and_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.pksdb");
    let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();

    let payload = encode_insert_payload(1, b"k", b"v", 0, false).unwrap();
    let ptr = regions.append(&payload).unwrap();
    regions.sync().unwrap();

    let (region_id, _) = unpack_record_ptr(ptr);
    assert_eq!(region_id, 0);

    let recovered = regions.recovery_scan().unwrap();
    assert_eq!(recovered.len(), 1);
    match decode_record(&recovered[0].0).unwrap() {
        Record::Insert {
            ns_id, key, value, ..
        } => {
            assert_eq!(ns_id, 1);
            assert_eq!(key, b"k");
            assert_eq!(value, b"v");
        }
        _ => panic!("expected insert"),
    }
}

#[test]
fn test_region_metas_updated_on_append() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("meta.pksdb");
    let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();

    let payload = encode_insert_payload(1, b"key_a", b"val", 0, false).unwrap();
    regions.append(&payload).unwrap();

    let payload2 = encode_insert_payload(1, b"key_b", b"val", 0, false).unwrap();
    regions.append(&payload2).unwrap();

    let metas = regions.metas();
    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].state, RegionState::Open);
    assert_eq!(metas[0].record_count, 2);
    assert_eq!(metas[0].key_zone.min_key.as_deref(), Some(&b"key_a"[..]));
    assert_eq!(metas[0].key_zone.max_key.as_deref(), Some(&b"key_b"[..]));
}

#[test]
fn test_region_batch_append() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batch.pksdb");
    let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();

    let payloads: Vec<Vec<u8>> = (0..10)
        .map(|i| encode_insert_payload(1, format!("k{}", i).as_bytes(), b"v", 0, false).unwrap())
        .collect();

    let refs: Vec<&[u8]> = payloads.iter().map(|p| p.as_slice()).collect();
    let batch = regions.append_batch(&refs).unwrap();

    assert_eq!(batch.offsets.len(), 10);
    let metas = regions.metas();
    assert_eq!(metas[0].record_count, 10);
}

#[test]
fn test_region_read_at_packed_ptr() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("read.pksdb");
    let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();

    let payload = encode_insert_payload(1, b"read_key", b"read_val", 0, false).unwrap();
    let ptr = regions.append(&payload).unwrap();

    let read_back = regions.read_at(ptr, payload.len()).unwrap();
    assert_eq!(read_back, payload);
}
