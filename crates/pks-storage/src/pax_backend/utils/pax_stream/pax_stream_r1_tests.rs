//! pax_stream_r1_tests（自 pax_stream.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};

fn entity() -> EntityDef {
    EntityDef {
        table_name: "st".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn tmp(name: &str) -> std::path::PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("pks_r1_{name}_{}", std::process::id()));
    p.set_extension("pax");
    p
}

#[test]
fn stream_write_finish_roundtrip_with_idx() {
    let path = tmp("rt");
    let e = entity();
    let mut w = PaxStreamTableWriter::create(&path, &e, 100, CompressionAlgo::Lz4, true).unwrap();
    for i in 1..=100i64 {
        w.push_row(i, serde_json::json!({"id": i, "v": i * 2}))
            .unwrap();
    }
    let blocks = w.finish().unwrap();
    assert_eq!(blocks, 1, "100 行 < BLOCK_SIZE 单块");
    // idx 旁车存在且可读：100 行块 (offset, 100, 1, 100)
    let idx_path = path.with_extension("pax.idx");
    let idx = read_pax_idx(&idx_path).unwrap().expect("idx 存在");
    assert_eq!(idx.len(), 1);
    assert_eq!(idx[0].1, 100);
    assert_eq!(idx[0].2, 1);
    assert_eq!(idx[0].3, 100);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&idx_path);
    let _ = std::fs::remove_file(path.with_extension("pax.idx.stats.tmp"));
}

#[test]
fn stream_declared_rows_mismatch_rejected() {
    let path = tmp("mis");
    let e = entity();
    // 声明 5000 行只写 3 行：finish 必须拒（InvalidData）
    let mut w =
        PaxStreamTableWriter::create(&path, &e, 5000, CompressionAlgo::None, false).unwrap();
    for i in 1..=3i64 {
        w.push_row(i, serde_json::json!({"id": i, "v": i})).unwrap();
    }
    let r = w.finish();
    assert!(r.is_err(), "声明与实写不符拒收");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn push_row_missing_field_fills_null_no_panic() {
    let path = tmp("null");
    let e = entity();
    let mut w = PaxStreamTableWriter::create(&path, &e, 2, CompressionAlgo::None, false).unwrap();
    // 缺 v 字段：补 Null 语义（与 insert_row 相同）
    w.push_row(1, serde_json::json!({"id": 1})).unwrap();
    // 非对象行：Err
    assert!(w.push_row(2, serde_json::json!([1, 2])).is_err());
    let _ = w.finish();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn blocks_written_counter_and_entity_access() {
    let path = tmp("meta");
    let e = entity();
    let mut w = PaxStreamTableWriter::create(&path, &e, 5, CompressionAlgo::Zstd, false).unwrap();
    assert_eq!(w.blocks_written(), 0);
    assert_eq!(w.entity().table_name, "st");
    for i in 1..=5i64 {
        w.push_row(i, serde_json::json!({"id": i, "v": i})).unwrap();
    }
    w.finish().unwrap();
    let _ = std::fs::remove_file(&path);
}

#[test]
fn read_pax_idx_missing_file_none_and_bad_magic_err() {
    let none = read_pax_idx(&tmp("nonexistent")).unwrap();
    assert!(none.is_none(), "缺文件 None（惰性扫描自行解析）");
    // 坏魔数：InvalidData
    let bad = tmp("bad");
    std::fs::write(bad.with_extension("pax.idx"), b"XXXXrest").unwrap();
    let r = read_pax_idx(&bad.with_extension("pax.idx"));
    assert!(r.is_err());
    let _ = std::fs::remove_file(bad.with_extension("pax.idx"));
}

#[test]
fn read_pax_idx_stats_v1_or_missing_none() {
    // 缺文件 → None（不报错）
    let s = read_pax_idx_stats(&tmp("nostats"), 1, 2).unwrap();
    assert!(s.is_none());
    // 坏魔数 → None（降级不报错——与 read_pax_idx 的 Err 口径不同，锁定差异）
    let bad = tmp("badstats");
    std::fs::write(bad.with_extension("pax.idx"), b"YYYYpad").unwrap();
    let s = read_pax_idx_stats(&bad.with_extension("pax.idx"), 1, 2).unwrap();
    assert!(s.is_none(), "坏魔数降级 None");
    let _ = std::fs::remove_file(bad.with_extension("pax.idx"));
}

#[test]
fn stream_multi_block_boundary() {
    // 跨块：2050 行 = 2×1024 + 尾 2 行
    let path = tmp("multi");
    let e = entity();
    let mut w = PaxStreamTableWriter::create(&path, &e, 2050, CompressionAlgo::Lz4, true).unwrap();
    for i in 1..=2050i64 {
        w.push_row(i, serde_json::json!({"id": i, "v": i % 97}))
            .unwrap();
    }
    let blocks = w.finish().unwrap();
    assert_eq!(blocks, 3, "2050 行 = 2 满块 + 2 行尾块");
    let idx = read_pax_idx(&path.with_extension("pax.idx"))
        .unwrap()
        .unwrap();
    assert_eq!(idx.len(), 3);
    // 块间键域不重叠（全局升序单射）
    for w in idx.windows(2) {
        assert!(w[0].3 < w[1].2, "块键域不重叠");
    }
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("pax.idx"));
    let _ = std::fs::remove_file(path.with_extension("pax.idx.stats.tmp"));
}
