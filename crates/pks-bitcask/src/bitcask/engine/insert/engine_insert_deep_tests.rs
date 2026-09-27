//! engine_insert_deep_tests（自 insert.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use crate::bitcask::engine::PksEngine;

fn engine() -> PksEngine {
    PksEngine::open_memory().unwrap()
}
fn key(k: i64) -> Vec<u8> {
    k.to_le_bytes().to_vec()
}

#[test]
fn insert_new_key_visible_and_counted() {
    let e = engine();
    e.create_namespace("ns1").unwrap();
    let off = e.insert("ns1", &key(1), b"value-1").unwrap();
    assert!(off > 0, "offset 在帧头之后");
    assert_eq!(e.get("ns1", &key(1)).unwrap(), Some(b"value-1".to_vec()));
    assert_eq!(e.record_count("ns1").unwrap(), 1);
}

#[test]
fn insert_same_key_overwrites_latest_visible() {
    // Plan 3 幂等性 bug 回归锚：DirectIndex 未刷新时 update 后 get 读旧值
    let e = engine();
    e.create_namespace_with_index("ns2", &["v".to_string()]).unwrap();
    let off1 = e.insert("ns2", &key(7), b"old").unwrap();
    let off2 = e.insert("ns2", &key(7), b"new").unwrap();
    assert!(off2 > off1, "覆盖写新 offset");
    assert_eq!(e.get("ns2", &key(7)).unwrap(), Some(b"new".to_vec()), "get 读到最新值");
    assert_eq!(e.record_count("ns2").unwrap(), 1, "覆盖不加计数");
}

#[test]
fn insert_many_offsets_align_with_pairs() {
    let e = engine();
    e.create_namespace("ns3").unwrap();
    let pairs: Vec<(Vec<u8>, Vec<u8>)> =
        (1..=20).map(|i| (key(i), format!("v{i}").into_bytes())).collect();
    let offsets = e.insert_many("ns3", &pairs).unwrap();
    assert_eq!(offsets.len(), 20);
    // 逐 key 读回验证 offset 语义（值与 pairs 对齐）
    for (i, (k, v)) in pairs.iter().enumerate() {
        assert_eq!(
            e.get("ns3", k).unwrap().as_deref(),
            Some(v.as_slice()),
            "pairs[{i}] 值对齐"
        );
    }
    assert_eq!(e.record_count("ns3").unwrap(), 20);
}

#[test]
fn insert_many_empty_and_overwrite_no_count() {
    let e = engine();
    e.create_namespace("ns4").unwrap();
    assert!(e.insert_many("ns4", &[]).unwrap().is_empty(), "空批空 Vec");
    let pairs = vec![(key(1), b"a".to_vec()), (key(2), b"b".to_vec())];
    e.insert_many("ns4", &pairs).unwrap();
    assert_eq!(e.record_count("ns4").unwrap(), 2);
    // 再批含 1 个已有 key + 1 个新 key：count 只加新
    let pairs2 = vec![(key(2), b"b2".to_vec()), (key(3), b"c".to_vec())];
    e.insert_many("ns4", &pairs2).unwrap();
    assert_eq!(e.record_count("ns4").unwrap(), 3, "覆盖不加计数");
    assert_eq!(e.get("ns4", &key(2)).unwrap(), Some(b"b2".to_vec()));
}

#[test]
fn insert_many_raw_counts_only_new_keys() {
    let e = engine();
    e.create_namespace("ns5").unwrap();
    let pairs = vec![(key(1), b"a".to_vec()), (key(2), b"b".to_vec())];
    let inserted = e.insert_many_raw("ns5", &pairs).unwrap();
    assert_eq!(inserted, 2, "新增计数");
    // 重跑同批：全部覆盖 → 新增 0
    let again = e.insert_many_raw("ns5", &pairs).unwrap();
    assert_eq!(again, 0, "覆盖不计入新增");
    assert_eq!(e.record_count("ns5").unwrap(), 2);
    assert_eq!(e.insert_many_raw("ns5", &[]).unwrap(), 0, "空批 0");
}

#[test]
fn raw_import_then_build_secondary_indexes() {
    // raw 导入（跳过字段索引）→ build_secondary_indexes 重建 → 条数=全量
    let e = engine();
    e.create_namespace("ns6").unwrap();
    let pairs: Vec<(Vec<u8>, Vec<u8>)> =
        (1..=100).map(|i| (key(i), format!("row-{i}").into_bytes())).collect();
    e.insert_many_raw("ns6", &pairs).unwrap();
    let rebuilt = e.build_secondary_indexes("ns6").unwrap();
    assert_eq!(rebuilt, 100, "重建条数 = 全量");
}

#[test]
fn duplicate_namespace_rejected() {
    let e = engine();
    e.create_namespace("dup").unwrap();
    assert!(e.create_namespace("dup").is_err(), "同名 NamespaceExists");
}

#[test]
fn insert_unknown_namespace_err() {
    let e = engine();
    assert!(e.insert("no_such_ns", &key(1), b"v").is_err());
}
