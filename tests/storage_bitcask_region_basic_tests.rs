/// Region 基础功能测试：pack/unpack、append/read、batch、sync、metas
use pks_db::storage::bitcask::format::{
    Record, decode_record, encode_insert_payload, encode_remove_payload,
};
use pks_db::storage::bitcask::journal::SyncPolicy;
use pks_db::storage::bitcask::region::{
    OFFSET_MASK, RegionManager, RegionState, pack_record_ptr, unpack_record_ptr,
};

#[test]
fn test_pack_record_ptr_roundtrip() {
    let ptr = pack_record_ptr(42, 123456);
    assert_eq!(unpack_record_ptr(ptr), (42, 123456));
}

#[test]
fn test_pack_unpack_zero_region_zero_offset() {
    let ptr = pack_record_ptr(0, 0);
    assert_eq!(ptr, 0);
    let (rid, off) = unpack_record_ptr(ptr);
    assert_eq!(rid, 0);
    assert_eq!(off, 0);
}

#[test]
fn test_pack_unpack_max_region_id() {
    let ptr = pack_record_ptr(u16::MAX, 100);
    let (rid, off) = unpack_record_ptr(ptr);
    assert_eq!(rid, u16::MAX);
    assert_eq!(off, 100);
}

#[test]
fn test_pack_unpack_offset_at_mask_boundary() {
    let max_offset = OFFSET_MASK;
    let ptr = pack_record_ptr(1, max_offset);
    let (rid, off) = unpack_record_ptr(ptr);
    assert_eq!(rid, 1);
    assert_eq!(off, max_offset);
}

#[test]
fn test_pack_offset_truncation_above_mask() {
    let big_offset = OFFSET_MASK + 1;
    let ptr = pack_record_ptr(0, big_offset);
    let (rid, off) = unpack_record_ptr(ptr);
    assert_eq!(rid, 0);
    assert_eq!(off, 0);
}

#[test]
fn test_unpack_record_ptr_all_bits_set() {
    let ptr: u64 = 0xFFFF_FFFF_FFFF_FFFF;
    let (rid, off) = unpack_record_ptr(ptr);
    assert_eq!(rid, 0xFFFF);
    assert_eq!(off, OFFSET_MASK);
}

#[test]
fn test_pack_unpack_roundtrip_max_values() {
    let ptr = pack_record_ptr(u16::MAX, OFFSET_MASK);
    let (rid, off) = unpack_record_ptr(ptr);
    assert_eq!(rid, u16::MAX);
    assert_eq!(off, OFFSET_MASK);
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

    let metas = regions.metas();
    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].state, RegionState::Open);
    assert_eq!(metas[0].record_count, 1);
    assert_eq!(metas[0].key_zone.min_key.as_deref(), Some(&b"k"[..]));
    assert_eq!(metas[0].key_zone.max_key.as_deref(), Some(&b"k"[..]));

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
fn test_region_manager_open_memory() {
    let regions = RegionManager::open_memory().unwrap();
    let payload = encode_insert_payload(1, b"k1", b"v1", 0, false).unwrap();
    let ptr = regions.append(&payload).unwrap();
    let (rid, _off) = unpack_record_ptr(ptr);
    assert_eq!(rid, 0);
    let metas = regions.metas();
    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].id, 0);
    assert_eq!(metas[0].record_count, 1);
}

#[test]
fn test_region_manager_open_memory_path() {
    let regions = RegionManager::open_memory().unwrap();
    assert_eq!(regions.path(), std::path::Path::new(":memory:"));
}

#[test]
fn test_region_manager_append_batch() {
    let regions = RegionManager::open_memory().unwrap();
    let p1 = encode_insert_payload(1, b"k1", b"v1", 0, false).unwrap();
    let p2 = encode_insert_payload(1, b"k2", b"v2", 0, false).unwrap();
    let p3 = encode_insert_payload(2, b"k3", b"v3", 100, false).unwrap();
    let result = regions.append_batch(&[&p1, &p2, &p3]).unwrap();
    assert_eq!(result.offsets.len(), 3);
    for ptr in &result.offsets {
        let (rid, _) = unpack_record_ptr(*ptr);
        assert_eq!(rid, 0);
    }
    regions.sync().unwrap();
    let recovered = regions.recovery_scan().unwrap();
    assert_eq!(recovered.len(), 3);
}

#[test]
fn test_region_manager_append_batch_empty() {
    let regions = RegionManager::open_memory().unwrap();
    let result = regions.append_batch(&[]).unwrap();
    assert!(result.offsets.is_empty());
    let recovered = regions.recovery_scan().unwrap();
    assert!(recovered.is_empty());
}

#[test]
fn test_region_manager_sync_empty() {
    let regions = RegionManager::open_memory().unwrap();
    regions.sync().unwrap();
}

#[test]
fn test_region_manager_sync_after_append() {
    let regions = RegionManager::open_memory().unwrap();
    let payload = encode_insert_payload(1, b"k", b"v", 0, false).unwrap();
    regions.append(&payload).unwrap();
    regions.sync().unwrap();
}

#[test]
fn test_region_manager_sync_after_batch() {
    let regions = RegionManager::open_memory().unwrap();
    let p1 = encode_insert_payload(1, b"a", b"1", 0, false).unwrap();
    let p2 = encode_insert_payload(1, b"b", b"2", 0, false).unwrap();
    regions.append_batch(&[&p1, &p2]).unwrap();
    regions.sync().unwrap();
}

#[test]
fn test_region_manager_read_at() {
    let regions = RegionManager::open_memory().unwrap();
    let payload = encode_insert_payload(1, b"k", b"v", 0, false).unwrap();
    let ptr = regions.append(&payload).unwrap();
    let read_data = regions.read_at(ptr, payload.len()).unwrap();
    assert_eq!(read_data, payload);
}

#[test]
fn test_region_id_of() {
    let ptr = pack_record_ptr(42, 123456);
    assert_eq!(RegionManager::region_id_of(ptr), 42);
}

#[test]
fn test_region_id_of_zero() {
    let ptr = pack_record_ptr(0, 0);
    assert_eq!(RegionManager::region_id_of(ptr), 0);
}

#[test]
fn test_region_id_of_max() {
    let ptr = pack_record_ptr(u16::MAX, OFFSET_MASK);
    assert_eq!(RegionManager::region_id_of(ptr), u16::MAX);
}

#[test]
fn test_region_manager_metas_after_multiple_appends() {
    let regions = RegionManager::open_memory().unwrap();
    let p1 = encode_insert_payload(1, b"alpha", b"v1", 0, false).unwrap();
    let p2 = encode_insert_payload(1, b"gamma", b"v2", 0, false).unwrap();
    let p3 = encode_insert_payload(1, b"beta", b"v3", 0, false).unwrap();
    regions.append(&p1).unwrap();
    regions.append(&p2).unwrap();
    regions.append(&p3).unwrap();
    let metas = regions.metas();
    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].record_count, 3);
    assert_eq!(metas[0].state, RegionState::Open);
    assert_eq!(metas[0].key_zone.min_key.as_deref(), Some(&b"alpha"[..]));
    assert_eq!(metas[0].key_zone.max_key.as_deref(), Some(&b"gamma"[..]));
}

#[test]
fn test_region_manager_metas_key_zone_after_batch() {
    let regions = RegionManager::open_memory().unwrap();
    let p1 = encode_insert_payload(1, b"zzz", b"v1", 0, false).unwrap();
    let p2 = encode_insert_payload(1, b"aaa", b"v2", 0, false).unwrap();
    let p3 = encode_insert_payload(1, b"mmm", b"v3", 0, false).unwrap();
    regions.append_batch(&[&p1, &p2, &p3]).unwrap();
    let metas = regions.metas();
    assert_eq!(metas[0].record_count, 3);
    assert_eq!(metas[0].key_zone.min_key.as_deref(), Some(&b"aaa"[..]));
    assert_eq!(metas[0].key_zone.max_key.as_deref(), Some(&b"zzz"[..]));
}

#[test]
fn test_region_manager_empty_recovery_scan() {
    let regions = RegionManager::open_memory().unwrap();
    let recovered = regions.recovery_scan().unwrap();
    assert!(recovered.is_empty());
}

#[test]
fn test_region_manager_empty_metas() {
    let regions = RegionManager::open_memory().unwrap();
    let metas = regions.metas();
    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].record_count, 0);
    assert_eq!(metas[0].state, RegionState::Open);
    assert!(metas[0].key_zone.min_key.is_none());
}

#[test]
fn test_region_state_equality() {
    assert_eq!(RegionState::Open, RegionState::Open);
    assert_eq!(RegionState::Sealed, RegionState::Sealed);
    assert_ne!(RegionState::Open, RegionState::Sealed);
}
