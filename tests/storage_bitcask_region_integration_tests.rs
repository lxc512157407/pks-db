/// Region 集成测试：持久化、恢复、并发、swap_file、压力测试
use pks_db::storage::bitcask::format::{encode_insert_payload, encode_remove_payload};
use pks_db::storage::bitcask::journal::SyncPolicy;
use pks_db::storage::bitcask::region::{RegionManager, RegionState, pack_record_ptr};
use std::sync::Arc;

#[test]
fn test_region_manager_file_mode_open_and_recover() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.pksdb");
    let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
    let p1 = encode_insert_payload(1, b"k1", b"v1", 0, false).unwrap();
    let p2 = encode_insert_payload(1, b"k2", b"v2", 0, false).unwrap();
    regions.append(&p1).unwrap();
    regions.append(&p2).unwrap();
    regions.sync().unwrap();
    let recovered = regions.recovery_scan().unwrap();
    assert_eq!(recovered.len(), 2);
}

#[test]
fn test_region_manager_reopen_persistence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("persist.pksdb");
    {
        let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
        for i in 0..5u32 {
            let key = format!("pk_{:04}", i);
            let val = format!("pv_{:04}", i);
            let payload =
                encode_insert_payload(1, key.as_bytes(), val.as_bytes(), 0, false).unwrap();
            regions.append(&payload).unwrap();
        }
        regions.sync().unwrap();
    }
    let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
    let recovered = regions.recovery_scan().unwrap();
    assert_eq!(recovered.len(), 5);
    let metas = regions.metas();
    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].record_count, 5);
    assert_eq!(metas[0].state, RegionState::Open);
}

#[test]
fn test_region_manager_recover_json_field_zone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fieldzone.pksdb");
    {
        let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
        let v1 = serde_json::json!({"age": 25, "score": 90.5}).to_string();
        let v2 = serde_json::json!({"age": 30, "score": 85.0}).to_string();
        let p1 = encode_insert_payload(1, b"user1", v1.as_bytes(), 0, false).unwrap();
        let p2 = encode_insert_payload(1, b"user2", v2.as_bytes(), 0, false).unwrap();
        regions.append(&p1).unwrap();
        regions.append(&p2).unwrap();
        regions.sync().unwrap();
    }
    let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
    let metas = regions.metas();
    let meta = &metas[0];
    assert_eq!(meta.record_count, 2);
    assert!(meta.field_zone.may_match_field("age", 25.0, 30.0));
    assert!(!meta.field_zone.may_match_field("age", 31.0, 40.0));
    assert!(meta.field_zone.may_match_field("score", 85.0, 90.5));
    assert!(!meta.field_zone.may_match_field("score", 91.0, 100.0));
}

#[test]
fn test_region_manager_read_zero_copy() {
    let regions = RegionManager::open_memory().unwrap();
    let payload = encode_insert_payload(1, b"zc_key", b"zc_val", 0, false).unwrap();
    let ptr = regions.append(&payload).unwrap();
    let result = regions
        .read_zero_copy(ptr, payload.len(), |slice| {
            assert_eq!(slice, &payload[..]);
            slice.to_vec()
        })
        .unwrap();
    assert_eq!(result, payload);
}

#[test]
fn test_region_manager_prefetch_at_does_not_panic() {
    let regions = RegionManager::open_memory().unwrap();
    let payload = encode_insert_payload(1, b"pf", b"val", 0, false).unwrap();
    let ptr = regions.append(&payload).unwrap();
    regions.prefetch_at(ptr);
}

#[test]
fn test_region_manager_prefetch_at_nonexistent_region() {
    let regions = RegionManager::open_memory().unwrap();
    let fake_ptr = pack_record_ptr(99, 0);
    regions.prefetch_at(fake_ptr);
}

#[test]
fn test_region_manager_get_journal_existing() {
    let regions = RegionManager::open_memory().unwrap();
    let journal = regions.get_journal(0);
    assert!(journal.is_some());
}

#[test]
fn test_region_manager_get_journal_nonexistent() {
    let regions = RegionManager::open_memory().unwrap();
    let journal = regions.get_journal(99);
    assert!(journal.is_none());
}

#[test]
fn test_region_manager_swap_file_resets_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("swap.pksdb");
    let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
    let p1 = encode_insert_payload(1, b"k1", b"v1", 0, false).unwrap();
    regions.append(&p1).unwrap();
    regions.sync().unwrap();

    let replacement_path = dir.path().join("replacement.pksdb");
    let replacement_regions = RegionManager::open(&replacement_path, SyncPolicy::OnFlush).unwrap();
    let p2 = encode_insert_payload(2, b"new_k", b"new_v", 0, false).unwrap();
    replacement_regions.append(&p2).unwrap();
    replacement_regions.sync().unwrap();

    regions.swap_file(&replacement_path).unwrap();
    let recovered = regions.recovery_scan().unwrap();
    assert_eq!(recovered.len(), 1);
    let metas = regions.metas();
    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].id, 0);
    assert_eq!(metas[0].state, RegionState::Open);
    assert_eq!(metas[0].record_count, 0);
    assert!(metas[0].file_size > 0);
}

#[test]
fn test_region_manager_remove_record_does_not_update_key_zone() {
    let regions = RegionManager::open_memory().unwrap();
    let insert = encode_insert_payload(1, b"aaa", b"v", 0, false).unwrap();
    let insert2 = encode_insert_payload(1, b"zzz", b"v", 0, false).unwrap();
    regions.append(&insert).unwrap();
    regions.append(&insert2).unwrap();
    let remove = encode_remove_payload(1, b"mmm").unwrap();
    regions.append(&remove).unwrap();
    let metas = regions.metas();
    assert_eq!(metas[0].record_count, 3);
    assert_eq!(metas[0].key_zone.min_key.as_deref(), Some(&b"aaa"[..]));
    assert_eq!(metas[0].key_zone.max_key.as_deref(), Some(&b"zzz"[..]));
}

#[test]
fn test_region_manager_many_appends() {
    let regions = RegionManager::open_memory().unwrap();
    let count = 500;
    for i in 0..count {
        let key = format!("stress_{:06}", i);
        let val = format!("value_{:06}", i);
        let payload = encode_insert_payload(1, key.as_bytes(), val.as_bytes(), 0, false).unwrap();
        regions.append(&payload).unwrap();
    }
    regions.sync().unwrap();
    let recovered = regions.recovery_scan().unwrap();
    assert_eq!(recovered.len(), count);
    let metas = regions.metas();
    assert_eq!(metas[0].record_count, count as u64);
}

#[test]
fn test_region_manager_large_value_write() {
    let regions = RegionManager::open_memory().unwrap();
    let large_val = vec![0xCDu8; 256 * 1024];
    let payload = encode_insert_payload(1, b"large_key", &large_val, 0, false).unwrap();
    let ptr = regions.append(&payload).unwrap();
    let read_data = regions.read_at(ptr, payload.len()).unwrap();
    assert_eq!(read_data, payload);
}

#[test]
fn test_region_manager_concurrent_appends() {
    let regions = Arc::new(RegionManager::open_memory().unwrap());
    let mut handles = Vec::new();
    for t in 0..4 {
        let rm = Arc::clone(&regions);
        handles.push(std::thread::spawn(move || {
            for i in 0..50 {
                let key = format!("c_t{}_k{}", t, i);
                let val = format!("c_t{}_v{}", t, i);
                let payload =
                    encode_insert_payload(1, key.as_bytes(), val.as_bytes(), 0, false).unwrap();
                rm.append(&payload).unwrap();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    regions.sync().unwrap();
    let recovered = regions.recovery_scan().unwrap();
    assert_eq!(recovered.len(), 200);
}

#[test]
fn test_region_manager_append_and_read_multiple() {
    let regions = RegionManager::open_memory().unwrap();
    let mut ptrs = Vec::new();
    for i in 0..20u32 {
        let key = format!("mr_{:04}", i);
        let val = format!("mv_{:04}", i);
        let payload = encode_insert_payload(
            i as u16 % 3,
            key.as_bytes(),
            val.as_bytes(),
            i as u64,
            false,
        )
        .unwrap();
        let ptr = regions.append(&payload).unwrap();
        ptrs.push((ptr, payload));
    }
    for (ptr, payload) in &ptrs {
        let read = regions.read_at(*ptr, payload.len()).unwrap();
        assert_eq!(read, *payload);
    }
}
