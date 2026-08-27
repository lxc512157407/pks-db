#![allow(clippy::unnecessary_get_then_check)]
/// 字段级 Zone Map 测试
/// 覆盖 field zone map 的构建、查询剪枝能力
use pks_db::storage::bitcask::format::encode_insert_payload;
use pks_db::storage::bitcask::journal::SyncPolicy;
use pks_db::storage::bitcask::region::RegionManager;

#[test]
fn test_field_zone_map_built_on_insert() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("zone.pksdb");
    let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();

    // 写入带 JSON value 的记录
    let row1 = serde_json::to_vec(&serde_json::json!({"age": 20, "score": 85.5})).unwrap();
    let payload1 = encode_insert_payload(1, b"k1", &row1, 0, false).unwrap();
    regions.append(&payload1).unwrap();

    let row2 = serde_json::to_vec(&serde_json::json!({"age": 35, "score": 92.0})).unwrap();
    let payload2 = encode_insert_payload(1, b"k2", &row2, 0, false).unwrap();
    regions.append(&payload2).unwrap();

    let metas = regions.metas();
    assert_eq!(metas.len(), 1);

    let fz = &metas[0].field_zone;

    // age 字段: min=20, max=35
    let age_range = fz.fields.get("age").expect("age field should exist");
    assert_eq!(age_range.min, Some(20.0));
    assert_eq!(age_range.max, Some(35.0));

    // score 字段: min=85.5, max=92.0
    let score_range = fz.fields.get("score").expect("score field should exist");
    assert_eq!(score_range.min, Some(85.5));
    assert_eq!(score_range.max, Some(92.0));
}

#[test]
fn test_field_zone_map_may_match() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prune.pksdb");
    let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();

    // 写入 age=20~30 的记录
    for age in 20..=30 {
        let row = serde_json::to_vec(&serde_json::json!({"age": age})).unwrap();
        let payload =
            encode_insert_payload(1, format!("k{}", age).as_bytes(), &row, 0, false).unwrap();
        regions.append(&payload).unwrap();
    }

    let metas = regions.metas();
    let fz = &metas[0].field_zone;

    // 查询 age [25, 28] → 可能命中
    assert!(fz.may_match_field("age", 25.0, 28.0));

    // 查询 age [15, 19] → 不可能命中（min=20）
    assert!(!fz.may_match_field("age", 15.0, 19.0));

    // 查询 age [31, 40] → 不可能命中（max=30）
    assert!(!fz.may_match_field("age", 31.0, 40.0));

    // 查询不存在的字段 → 保守返回 true
    assert!(fz.may_match_field("nonexistent", 0.0, 100.0));
}

#[test]
fn test_field_zone_map_recovered_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recover.pksdb");

    // 第一次写入
    {
        let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
        let row = serde_json::to_vec(&serde_json::json!({"value": 42.0})).unwrap();
        let payload = encode_insert_payload(1, b"k", &row, 0, false).unwrap();
        regions.append(&payload).unwrap();
        regions.sync().unwrap();
    }

    // 重新打开后恢复 zone map
    {
        let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
        let metas = regions.metas();
        let fz = &metas[0].field_zone;
        let range = fz
            .fields
            .get("value")
            .expect("value field should exist after recovery");
        assert_eq!(range.min, Some(42.0));
        assert_eq!(range.max, Some(42.0));
    }
}

#[test]
fn test_field_zone_map_ignores_non_numeric() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nonnum.pksdb");
    let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();

    let row = serde_json::to_vec(&serde_json::json!({"name": "alice", "age": 25})).unwrap();
    let payload = encode_insert_payload(1, b"k", &row, 0, false).unwrap();
    regions.append(&payload).unwrap();

    let metas = regions.metas();
    let fz = &metas[0].field_zone;

    // name 是字符串，不应该出现在 field zone map 中
    assert!(!fz.fields.get("name").is_some());

    // age 是数值，应该存在
    assert!(fz.fields.get("age").is_some());
}
