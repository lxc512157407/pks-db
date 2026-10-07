//! fsst_tests（自 pax_io_v5.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use crate::columnar_store::ColumnBlock;
use crate::columnar_store::ColumnValue;

fn str_col(vals: Vec<Option<&str>>) -> ColumnBlock {
    let mut col = ColumnBlock::from_values(
        vals.iter()
            .map(|v| match v {
                Some(s) => ColumnValue::Str((*s).into()),
                None => ColumnValue::Null,
            })
            .collect(),
    );
    col.finalize();
    col.compute_zone_map();
    col
}

fn block_of(col: ColumnBlock) -> crate::pax_backend::pax_blocks::PaxBlock {
    let n = col.row_count;
    crate::pax_backend::pax_blocks::PaxBlock {
        keys: (0..n as i64).collect(),
        deleted: vec![false; n],
        columns: vec![col],
        row_count: n,
        bloom: None,
        evicted: false,
        estimated_size: 0,
            sorted_by_pk: false,
    }
}

/// 块帧 enc_tag（v5 帧第 12+8n+⌈n/8⌉ 字节）
fn lane_of(buf: &[u8], n: usize) -> u8 {
    buf[12 + 8 * n + n.div_ceil(8)]
}

#[test]
fn fsst_lane_and_roundtrip_local() {
    // 短重复串（分类字段形态）：FSST 应胜出 dict/var
    let kinds = ["alpha", "beta", "gamma", "delta"];
    let vals: Vec<Option<&str>> = (0..500).map(|i| Some(kinds[i % kinds.len()])).collect();
    let block = block_of(str_col(vals.clone()));
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("写块");
    assert_eq!(lane_of(&buf, 500), 11, "短重复串应落 FSST");

    // 本 crate 读臂 roundtrip
    let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
    for (i, want) in vals.iter().enumerate() {
        match want {
            Some(s) => assert_eq!(
                back.columns[0].get(i),
                Some(ColumnValue::Str((*s).into())),
                "row {i}"
            ),
            None => assert_eq!(back.columns[0].get(i), Some(ColumnValue::Null), "row {i}"),
        }
    }
}

#[test]
fn fsst_null_rows_via_sentinel() {
    // null 行走 0xFF 哨兵（帧 flags=0 无 validity）
    let vals: Vec<Option<&str>> = (0..200)
        .map(|i| if i % 5 == 0 { None } else { Some("enum_val") })
        .collect();
    let block = block_of(str_col(vals.clone()));
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("写块");
    assert_eq!(lane_of(&buf, 200), 11);
    // 列帧 flags 位（公共头第 11 字节）应恒 0
    let off = 12 + 8 * 200 + 200usize.div_ceil(8);
    assert_eq!(buf[off + 10], 0, "FSST 帧 flags 恒 0");
    let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
    for (i, want) in vals.iter().enumerate() {
        let got = back.columns[0].get(i);
        match want {
            Some(s) => assert_eq!(got, Some(ColumnValue::Str((*s).into())), "row {i}"),
            None => assert!(
                matches!(got, Some(ColumnValue::Null))
                    || back.columns[0].null_bitmap.get(i).copied().unwrap_or(false),
                "row {i} 应 null"
            ),
        }
    }
}

#[test]
fn fsst_long_strings_fall_back() {
    // 长串（>8B 无法单符号）→ 回落 dict/var 车道
    let vals: Vec<Option<&str>> = (0..300)
        .map(|i| Some("this-is-a-long-string-value"))
        .collect();
    let block = block_of(str_col(vals));
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("写块");
    let lane = lane_of(&buf, 300);
    assert_ne!(lane, 11, "长串不应落 FSST（实得 {lane}）");
}

#[test]
fn fsst_high_distinct_falls_back() {
    // 高 distinct 短串（>254）→ 码域满回落
    let owned: Vec<String> = (0..300).map(|i| format!("v{i:03}")).collect();
    let vals: Vec<Option<&str>> = owned.iter().map(|s| Some(s.as_str())).collect();
    let block = block_of(str_col(vals));
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("写块");
    let lane = lane_of(&buf, 300);
    assert_ne!(lane, 11, "高 distinct 不应落 FSST（实得 {lane}）");
}

/// pks-format 参考读侧独立解码对拍
#[test]
fn fsst_crosscheck_reference_reader() {
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    let kinds = [
        "/api/v1/users",
        "/api/v1/orders",
        "/api/v2/items",
        "/health",
    ];
    let vals: Vec<Option<&str>> = (0..400)
        .map(|i| {
            if i % 9 == 0 {
                None
            } else {
                Some(kinds[i % kinds.len()])
            }
        })
        .collect();
    let block = block_of(str_col(vals.clone()));
    let dir = std::env::temp_dir().join(format!("fsst_{:?}", std::thread::current().id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.pax");
    let entity = EntityDef {
        table_name: "t".into(),
        fields: vec![FieldDef {
            name: "c0".into(),
            field_type: FieldType::String,
            nullable: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut w = crate::pax_backend::utils::pax_stream::PaxStreamTableWriter::create(
        &path,
        &entity,
        block.row_count as u64,
        crate::pax_backend::utils::CompressionAlgo::Zstd,
        false,
    )
    .expect("流创建");
    w.write_block(block.clone()).expect("写块");
    w.finish().expect("finish");
    let bytes = std::fs::read(&path).expect("读回");

    let pf = pks_format::pax::PaxFile::parse_pax(&bytes).expect("pks-format 解析");
    let mut blk = pf.iter_blocks().remove(0).expect("块解析");
    blk.parse_columns(1).expect("列帧解析");
    if let pks_format::pax::DecodedColumn::Str(v) = &blk.column_frames[0].decoded {
        assert_eq!(v.len(), vals.len());
        for (i, (got, want)) in v.iter().zip(vals.iter()).enumerate() {
            match want {
                Some(s) => assert_eq!(got.as_deref(), Some(*s), "row {i}"),
                None => assert!(got.is_none(), "row {i} 应 null"),
            }
        }
    } else {
        panic!("参考读侧应解出 Str");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
