//! v5_idx_crosscheck_tests（自 pax_io_v5.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use crate::pax_backend::pax_table::PaxTable;
use crate::pax_backend::utils::pax_io::CompressionAlgo;
use crate::pax_backend::utils::pax_stream::PaxStreamTableWriter;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::value::CompactValue;
use pks_format::pax::check_pairing;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "idx_xchk".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

#[test]
fn v3_idx_written_by_stream_parses_in_pks_format() {
    let _var_zstd_off = VarZstdOff::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("idx_xchk.pax");
    let rows = 2500i64; // 3 块（1024/块）

    {
        let mut w = PaxStreamTableWriter::create(
            &path,
            &entity(),
            rows as u64,
            CompressionAlgo::Zstd,
            true,
        )
        .unwrap();
        for i in 1..=rows {
            w.push_row(i, serde_json::json!({"id": i, "name": format!("n{i}")}))
                .unwrap();
        }
        w.finish().unwrap();
    }

    // pks-format 独立解析 .pax + .idx
    let pax_bytes = std::fs::read(&path).unwrap();
    let pf = pks_format::pax::PaxFile::parse_pax(&pax_bytes).expect("pks-format parse v5");
    assert_eq!(pf.header.num_blocks, 3);
    assert_eq!(pf.header.seq_u64(), 1);

    let idx_bytes = std::fs::read(path.with_extension("pax.idx")).unwrap();
    let ix = pks_format::idx::IdxFile::parse(&idx_bytes).expect("pks-format parse idx v3");
    assert_eq!(ix.header.seq, 1);
    assert_eq!(ix.header.num_blocks, 3);

    // 配对校验（seq/num_blocks/stat_cols）
    check_pairing(&pf.header, &ix).expect("pairing must hold");

    // 基表对拍：offset 落在 .pax 内、block_len>0、key 范围一致
    let e = entity();
    for (i, entry) in ix.base_entries.iter().enumerate() {
        assert!(
            entry.offset as usize >= 40 + (4 + 2) + (4 + 4),
            "基表 offset 应在列名节之后"
        );
        assert!(entry.block_len & 0x7FFF_FFFF > 0);
        assert!(!entry.overlaps, "流式物化新块恒不重叠");
        let rc_off = entry.offset as usize + 8;
        let rc = u32::from_le_bytes(pax_bytes[rc_off..rc_off + 4].try_into().unwrap());
        assert!(rc >= 1 && rc <= 1024, "块 {i} row_count {rc} 合法域");
        let _ = &e;
    }

    // bloom 条目逐块对拍：bloom_entries[i] = 块 i 主键位图——块内 keys 全命中（零漏检）
    let s = ix.stats.as_ref().unwrap();
    assert_eq!(s.bloom_entries.len(), 3);
    let pf_blocks: Vec<_> = pf
        .iter_blocks()
        .into_iter()
        .enumerate()
        .map(|(bi, br)| {
            let mut bb = br.expect("idx 对拍块解析");
            bb.parse_columns(2).expect("列帧解析");
            bb
        })
        .collect();
    for (bi, entry) in s.bloom_entries.iter().enumerate() {
        assert!(entry.is_present, "块 {bi} bloom 必在");
        assert_eq!(entry.column_idx, 0);
        for k in &pf_blocks[bi].keys {
            assert!(
                pks_format::bloom::bloom_contains(&entry.bitmap, &k.to_le_bytes(), 10, 0),
                "块 {bi} bloom 漏检 key {k}"
            );
        }
    }

    // 列统计节对拍：2 列 × 3 块
    let s = ix.stats.as_ref().unwrap();
    assert_eq!(s.column_stats.len(), 2);
    assert_eq!(s.column_stats[0].entries.len(), 3);
    // id 列无 null，distinct=行数
    let total_rows: u32 = s.column_stats[0]
        .entries
        .iter()
        .map(|(n, _)| n)
        .sum::<u32>();
    assert_eq!(total_rows, 0, "id 列无 null");
    let total_distinct: u32 = s.column_stats[0].entries.iter().map(|(_, d)| d).sum();
    assert_eq!(total_distinct as i64, rows);

    // LazyPaxSource 也应能打开（v3 idx 读分支 + v5 块读）
    let lazy = crate::pax_backend::utils::pax_lazy::LazyPaxSource::open(&path, &entity()).unwrap();
    assert_eq!(lazy.total_rows(), rows as u64);
}
