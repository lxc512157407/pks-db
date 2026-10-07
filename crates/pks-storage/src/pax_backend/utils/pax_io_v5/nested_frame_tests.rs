//! nested_frame_tests（自 pax_io_v5.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use crate::columnar_store::ColumnBlock;
use crate::columnar_store::ColumnValue;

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

fn lane_of(buf: &[u8], n: usize) -> u8 {
    buf[12 + 8 * n + n.div_ceil(8)]
}

#[test]
fn list_roundtrip_varlen_null_empty() {
    // 变长列表三态：null 行 / 空列表 / 多元素——roundtrip 逐行逐子值
    // 子列值域同型（Arrow offset 模型约束：单一子列帧单型——
    // 混型经 from_values 类型提升，不在此测）
    let rows: Vec<ColumnValue> = vec![
        ColumnValue::List(vec![
            ColumnValue::I64(1),
            ColumnValue::I64(2),
            ColumnValue::I64(3),
        ]),
        ColumnValue::Null,         // 行级 null
        ColumnValue::List(vec![]), // 空列表（合法态，与 null 区分）
        ColumnValue::List(vec![ColumnValue::I64(7)]),
        ColumnValue::Null,
        ColumnValue::List((0..50).map(|i| ColumnValue::I64(i)).collect()), // 长列表
    ];
    let expect: Vec<ColumnValue> = rows.clone();
    let mut col = ColumnBlock::from_values(rows);
    col.finalize();
    col.compute_zone_map();
    let n = col.row_count;
    let block = block_of(col);
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("写块");
    assert_eq!(lane_of(&buf, n), 13, "LIST 列应落 enc 13");

    let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
    let nulls = &back.columns[0].null_bitmap;
    assert!(
        nulls.get(1).copied().unwrap_or(false) && nulls.get(4).copied().unwrap_or(false),
        "行 1/4 应 null"
    );
    for (i, want) in expect.iter().enumerate() {
        let got = back.columns[0].get(i);
        match want {
            ColumnValue::Null => assert!(nulls.get(i).copied().unwrap_or(false), "row {i}"),
            ColumnValue::List(vals) => {
                let got_vals = match got {
                    Some(ColumnValue::List(v)) => v,
                    other => panic!("row {i} 应为 List，实得 {other:?}"),
                };
                assert_eq!(got_vals, *vals, "row {i} 子值逐个相等");
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn list_nested_list_recursive() {
    let rows: Vec<ColumnValue> = (0..20)
        .map(|i| {
            let inner_nums: Vec<ColumnValue> =
                (0..(i % 4)).map(|j| ColumnValue::I64(i * 10 + j)).collect();
            ColumnValue::List(vec![
                ColumnValue::List(inner_nums),
                // 子列同型约束（Arrow 语义）：标记值 10000+i 表达"第二子列表"存在
                ColumnValue::List(vec![ColumnValue::I64(10000 + i)]),
            ])
        })
        .collect();
    let expect: Vec<ColumnValue> = rows.clone();
    let mut col = ColumnBlock::from_values(rows);
    col.finalize();
    col.compute_zone_map();
    let block = block_of(col);
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("写块");
    let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
    for (i, want) in expect.iter().enumerate() {
        assert_eq!(
            back.columns[0].get(i),
            Some(want.clone()),
            "row {i} 结构相等（二层嵌套）"
        );
    }
}

#[test]
fn struct_roundtrip_field_names_preserved() {
    // STRUCT 自描述：字段名/字段序/逐字段值 roundtrip
    let mk_row = |i: i64| {
        ColumnValue::Struct(vec![
            ("id".to_string(), ColumnValue::I64(i)),
            (
                "name".to_string(),
                ColumnValue::Str(format!("user-{i}").into()),
            ),
            ("score".to_string(), ColumnValue::F64(i as f64 * 0.5)),
        ])
    };
    let mut rows: Vec<ColumnValue> = (0..30).map(mk_row).collect();
    rows[7] = ColumnValue::Null; // 行级 null
    let expect: Vec<ColumnValue> = rows.clone();
    let mut col = ColumnBlock::from_values(rows);
    col.finalize();
    col.compute_zone_map();
    let n = col.row_count;
    let block = block_of(col);
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("写块");
    assert_eq!(lane_of(&buf, n), 14, "STRUCT 列应落 enc 14");

    let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
    assert!(
        back.columns[0].null_bitmap.get(7).copied().unwrap_or(false),
        "行 7 应 null"
    );
    for (i, want) in expect.iter().enumerate() {
        if matches!(want, ColumnValue::Null) {
            continue;
        }
        assert_eq!(
            back.columns[0].get(i),
            Some(want.clone()),
            "row {i} 字段名+值结构相等"
        );
    }
}

/// §7.7 注入①：STRUCT 子帧 data_count 不等 → 读侧响亮报错
#[test]
fn struct_child_count_mismatch_rejected() {
    // 手构坏帧：field_count=1、名 "a"、无 validity、子帧 data_count=999 ≠ 本帧
    let n = 4usize;
    let mut col = ColumnBlock::from_values(vec![
        ColumnValue::Struct(vec![(
            "a".to_string(),
            ColumnValue::I64(1)
        )]);
        n
    ]);
    col.finalize();
    col.compute_zone_map();
    let block = block_of(col);
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("写块");
    // 篡改：本帧 data_count（公共头 1..5）改 3 → 子帧 4 != 3；
    // 篡改后重算块 CRC（块 CRC 覆盖 block_len 起的块体——不重算会先炸 CRC，
    // 到不了 data_count 校验）
    let off = 12 + 8 * n + n.div_ceil(8);
    buf[off + 1..off + 5].copy_from_slice(&3u32.to_le_bytes());
    let crc = crc32fast::hash(&buf[4..]);
    buf[0..4].copy_from_slice(&crc.to_le_bytes());
    let r = read_pax_block_v5_from_slice(&buf, 1, None);
    let err = r.err().expect("data_count 不等应报错");
    assert!(
        err.to_string().contains("data_count"),
        "错误应含 data_count：{err}"
    );
}

/// §7.7 注入②：深度 33 → 写侧拒绝
#[test]
fn nested_depth_33_rejected() {
    // 构造 33 层 List 嵌套值
    let mut v = ColumnValue::I64(1);
    for _ in 0..33 {
        v = ColumnValue::List(vec![v]);
    }
    let mut col = ColumnBlock::from_values(vec![v]);
    col.finalize();
    col.compute_zone_map();
    let block = block_of(col);
    let mut buf = Vec::new();
    let r = write_pax_block_v5(&mut buf, &block);
    let err = r.err().expect("深度 33 应拒绝");
    assert!(err.to_string().contains("depth"), "错误应含 depth：{err}");
}

/// 深度 32（上限内）应通过
#[test]
fn nested_depth_32_passes() {
    let mut v = ColumnValue::I64(1);
    for _ in 0..32 {
        v = ColumnValue::List(vec![v]);
    }
    let expect = v.clone();
    let mut col = ColumnBlock::from_values(vec![v]);
    col.finalize();
    col.compute_zone_map();
    let block = block_of(col);
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("深度 32 应通过");
    let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
    assert_eq!(back.columns[0].get(0), Some(expect), "32 层结构相等");
}
