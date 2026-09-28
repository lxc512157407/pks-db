use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::value::CompactValue;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "io".into(),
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

fn table_with(n: i64) -> crate::pax_backend::pax_table::PaxTable {
    let mut t = crate::pax_backend::pax_table::PaxTable::new(&entity());
    t.insert_compact_batch(
        (1..=n)
            .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i * 3)]))
            .collect(),
    );
    t.flush_buffer_compact();
    t
}

fn tmp(name: &str) -> std::path::PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("pks_r1io_{name}_{}", std::process::id()));
    p.set_extension("pax");
    p
}

fn roundtrip(algo: CompressionAlgo, n: i64) {
    let path = tmp(&format!("rt_{algo:?}"));
    let e = entity();
    let mut t = table_with(n);
    let names = vec!["id".to_string(), "v".to_string()];
    flush_table_to_file_with(&mut t, &path, &names, algo).expect("flush");
    let loaded = crate::pax_backend::utils::pax_io_table::load_table_from_file(&path, &entity())
        .expect("load");
    let rows = loaded.scan_all();
    assert_eq!(rows.len() as i64, n, "{algo:?} 往返行数");
    // 值抽检（首尾）
    assert_eq!(rows[0].values[1].to_json_value().as_i64(), Some(3));
    assert_eq!(
        rows[(n - 1) as usize].values[1].to_json_value().as_i64(),
        Some(n * 3)
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn roundtrip_none_lz4_zstd() {
    roundtrip(CompressionAlgo::None, 50);
    roundtrip(CompressionAlgo::Lz4, 50);
    roundtrip(CompressionAlgo::Zstd, 50);
}

#[test]
fn roundtrip_multi_block_2100_rows() {
    roundtrip(CompressionAlgo::Lz4, 2100);
}

#[test]
fn overwrite_replaces_not_appends() {
    let path = tmp("ow");
    let mut t1 = table_with(10);
    let names = vec!["id".to_string(), "v".to_string()];
    flush_table_to_file_with(&mut t1, &path, &names, CompressionAlgo::Lz4).unwrap();
    // 二次 flush 5 行：完全替换（非追加）
    let mut t2 = table_with(5);
    flush_table_to_file_with(&mut t2, &path, &names, CompressionAlgo::Lz4).unwrap();
    let loaded =
        crate::pax_backend::utils::pax_io_table::load_table_from_file(&path, &entity()).unwrap();
    assert_eq!(loaded.scan_all().len(), 5, "覆盖写语义");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn load_missing_file_err() {
    let r = crate::pax_backend::utils::pax_io_table::load_table_from_file(&tmp("never"), &entity());
    assert!(r.is_err());
}

#[test]
fn flush_empty_table_zero_blocks() {
    let path = tmp("empty");
    let mut t = crate::pax_backend::pax_table::PaxTable::new(&entity());
    let names = vec!["id".to_string(), "v".to_string()];
    flush_table_to_file_with(&mut t, &path, &names, CompressionAlgo::Lz4).unwrap();
    let loaded =
        crate::pax_backend::utils::pax_io_table::load_table_from_file(&path, &entity()).unwrap();
    assert_eq!(loaded.scan_all().len(), 0, "空表 0 块可往返");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn default_algo_is_lz4() {
    assert_eq!(CompressionAlgo::default(), CompressionAlgo::Lz4);
}
