//! v5_crosscheck_tests（自 pax_io_v5.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;

#[test]
fn v5_lane_gauge_counts_hits() {
    // 车道仪表（BATCH-15 第 0 步）：全局计数在并行测试下不可绝对断言，
    // 取 snapshot 前后差值。窄值域 I64 列应命中 FORBP；短重复串列应命中
    // FSST/DICT 之一。
    let before = v5_lane_snapshot();

    let mut b =
        ColumnBlock::from_values((0..64).map(|i| ColumnValue::I64(i % 8)).collect::<Vec<_>>());
    b.finalize();
    let frame = build_v5_frame(&b).expect("forbp frame");
    assert!(!frame.is_empty());

    let mut b2 = ColumnBlock::from_values(
        ["aa", "bb", "aa", "bb", "cc", "aa", "bb", "aa"]
            .iter()
            .map(|s| ColumnValue::Str((*s).to_string()))
            .collect::<Vec<_>>(),
    );
    b2.finalize();
    let _ = build_v5_frame(&b2).expect("str frame");

    let after = v5_lane_snapshot();
    let idx = |l: V5Lane| l as usize;
    assert!(
        after[idx(V5Lane::Forbp)].1 > before[idx(V5Lane::Forbp)].1,
        "forbp 车道应被命中"
    );
    let hit = [V5Lane::Fsst, V5Lane::Dict]
        .iter()
        .any(|l| after[idx(*l)].1 > before[idx(*l)].1);
    assert!(hit, "fsst/dict 至少一条命中");
    let dump = v5_lane_dump();
    assert!(
        dump.contains("FORBP") && dump.contains("FSST"),
        "dump 含车道名"
    );
}

#[test]
fn v5_forbp_fastpath_boundary_roundtrip() {
    // S1b 快路径边界（BATCH-15-5）：bit_width = 0 / <=56 / >56 三域 +
    // 跨零值域 + 非对齐位偏移 + 尾部截断读——与通用逐位路径值级等价。
    use crate::columnar_store::ColumnBlock;
    use pks_common::column_value::ColumnValue;

    let cases: Vec<Vec<i64>> = vec![
        vec![7; 64],                                     // 全同值（bit_width 走 0 或 1）
        (0..64).map(|i| i % 8).collect(),                // 窄值域 → 小 bit_width
        (0..200).map(|i| i * 37 % 1000 - 500).collect(), // 跨零
        (0..300).map(|i| (i as i64 * 7919) % 1_000_003).collect(), // ~20bit
        (0..500).map(|i| i as i64 * 1_000_007).collect(), // 大值 → 宽 bit_width
        vec![-1, 1, -1, 1, i64::MIN, i64::MAX, 0, -0],   // 极值
    ];
    for vals in &cases {
        let mut b = ColumnBlock::from_values(
            vals.iter()
                .map(|&v| ColumnValue::I64(v))
                .collect::<Vec<_>>(),
        );
        b.finalize();
        b.compute_zone_map();
        let frame = build_v5_frame(&b).expect("forbp frame");
        // 读回（read_pax_block_v5_from_slice 要求完整块帧；这里直接读列帧）
        let (col, _) = super::read_column_block_v5_from_slice(&frame).expect("read col frame");
        let got: Vec<i64> = match &col.data {
            pks_common::columnar_types::TypedColumn::I64(v) => v.to_vec(),
            other => panic!("期望 I64，得到 {other:?}"),
        };
        assert_eq!(&got, vals, "forbp roundtrip 值级一致（n={}）", vals.len());
    }
}

#[test]
fn v5_forbp_dec128_wide_bitwidth_roundtrip() {
    // DEC128（width=16）可能产生 bit_width > 56 → 走通用逐位路径——
    // 与快路径共用同一 raw 出口，值级必须一致。
    use crate::columnar_store::ColumnBlock;
    use pks_common::column_value::ColumnValue;

    let vals: Vec<i128> = (0..128)
        .map(|i| (i as i128 * 1_000_000_007) % 10_i128.pow(15))
        .collect();
    let mut b = ColumnBlock::from_values(
        vals.iter()
            .map(|&v| ColumnValue::Decimal128(v, 2))
            .collect::<Vec<_>>(),
    );
    b.finalize();
    b.compute_zone_map();
    let frame = build_v5_frame(&b).expect("dec128 frame");
    let (col, _) = super::read_column_block_v5_from_slice(&frame).expect("read col frame");
    let (got, scale) = match &col.data {
        pks_common::columnar_types::TypedColumn::Decimal128(v, s) => (v.to_vec(), *s),
        other => panic!("期望 Decimal128，得到 {other:?}"),
    };
    assert_eq!(scale, 2, "dec128 scale 往返");
    assert_eq!(got, vals, "dec128 forbp roundtrip 值级一致");
}

#[test]
fn v5_var_zstd_extension_flag_contract() {
    // 扩展位契约（BATCH-13）：大 str 列（≥512B 触发压缩）→
    // ① 帧公共头 flags 置 0x04 位；② storage 读回值正确（自实现解压）。
    // （参考读侧声明式 VarZstdUnsupported 由 pks-format 侧保证——零依赖
    // 纪律下扩展位以声明式拒绝为界，冻结核心对拍走 VarZstdOff guard）
    // 持锁串行化：并行对拍 guard 关闭期间本测试不跑（否则压缩不触发）
    let _lock = VAR_ZSTD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let vals: Vec<ColumnValue> = (0..200)
        .map(|i| ColumnValue::Str(format!("payload-{i:04}-padding-xxxxxxxx")))
        .collect();
    let mut b = ColumnBlock::from_values(vals);
    b.finalize();
    let frame = build_v5_frame(&b).expect("frame");
    // 公共头 11B：[enc_tag u8][data_count u32][frame_len u32][phys u8][flags u8]
    assert_eq!(frame[0], 7, "enc_tag = VAR");
    assert!(
        frame[10] & 0x04 != 0,
        "flags 0x{:02x} 应含 VAR_ZSTD 位",
        frame[10]
    );
    let (cb, _) = read_column_block_v5_from_slice(&frame).expect("storage readback");
    assert_eq!(
        cb.data.get(0),
        Some(ColumnValue::Str("payload-0000-padding-xxxxxxxx".into()))
    );
    assert_eq!(
        cb.data.get(199),
        Some(ColumnValue::Str("payload-0199-padding-xxxxxxxx".into()))
    );
}

use crate::pax_backend::pax_table::PaxTable;
use crate::pax_backend::utils::pax_io::{CompressionAlgo, flush_table_to_file_with};
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::value::CompactValue;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "xchk".into(),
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
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "score".into(),
                field_type: FieldType::F64,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "amt".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn tmp(name: &str) -> std::path::PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("pks_v5_xchk_{name}_{}", std::process::id()));
    p.set_extension("pax");
    p
}

/// 构造混合表：2 块（8192 行触发双块），含 null/NaN/负值/deleted 混合
fn mixed_table() -> PaxTable {
    let mut t = PaxTable::new(&entity());
    let mut rows: Vec<(i64, Vec<CompactValue>)> = Vec::new();
    for i in 1..=10000i64 {
        let name = if i % 7 == 0 {
            CompactValue::Null // var 列 null
        } else {
            CompactValue::String(format!("row-{i}"))
        };
        // f64 含 NaN（payload 保真对拍）与负值
        let score = if i % 11 == 0 {
            CompactValue::Null
        } else if i % 13 == 0 {
            CompactValue::F64(f64::from_bits(0x7FF8_0000_DEAD_0001 | (i as u64 & 0xFFFF)))
        } else {
            CompactValue::F64(-i as f64 / 3.0)
        };
        let amt = CompactValue::Decimal128((i * 100) as i128, 2);
        rows.push((i, vec![CompactValue::I64(i), name, score, amt]));
    }
    t.insert_compact_batch(rows);
    t.flush_buffer_compact();
    // 混合删除：每 9 行标删 1 行（跨两块）
    let n = t.total_rows;
    let mut del = 0usize;
    for b in t.blocks.iter_mut() {
        for r in 0..b.row_count {
            if (b.keys[r] as usize + del) % 9 == 0 {
                b.deleted[r] = true;
            }
        }
        del += b.row_count;
    }
    let _ = n;
    t
}

#[test]
fn v5_crosscheck_pks_format_reads_what_storage_writes() {
    let _var_zstd_off = VarZstdOff::new();
    let path = tmp("full");
    let mut t = mixed_table();
    let names: Vec<String> = t.field_names.clone();
    let snap: Vec<(Vec<i64>, Vec<bool>, Vec<Vec<(ColumnValue, bool)>>)> = t
        .blocks
        .iter()
        .map(|b| {
            (
                b.keys.clone(),
                b.deleted.clone(),
                b.columns
                    .iter()
                    .map(|c| {
                        (0..c.data.len())
                            .map(|i| {
                                let is_null = c.null_bitmap.get(i).copied().unwrap_or(false);
                                // 底层值快照（null 行为空占位）+ null 位分开存
                                (c.data.get(i).unwrap_or(ColumnValue::Null), is_null)
                            })
                            .collect()
                    })
                    .collect(),
            )
        })
        .collect();
    flush_table_to_file_with(&mut t, &path, &names, CompressionAlgo::Zstd).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);

    // ── pks-format 参考读侧独立解析（不共享任何写侧状态）──
    let pf = pks_format::pax::PaxFile::parse_pax(&bytes).expect("pks-format must parse v5");
    assert_eq!(pf.header.version, 5);
    assert_eq!(pf.header.num_blocks as usize, snap.len());
    assert_eq!(pf.header.num_columns, 4);
    assert_eq!(pf.column_names, names);
    assert!(pf.header.seq_u64() >= 1, "flush 后 seq 必须 bump");

    let blocks = pf.iter_blocks();
    assert_eq!(blocks.len(), snap.len());
    for (si, pr) in snap.iter().zip(blocks) {
        let mut b = pr.expect("pks-format must parse block");
        assert_eq!(b.row_count as usize, si.1.len());
        assert_eq!(b.keys, si.0);
        // deleted：位图（LSB-first）→ 逐行 bool 对拍
        for (i, want) in si.1.iter().enumerate() {
            let got = b.deleted[i / 8] & (1 << (i % 8)) != 0;
            assert_eq!(got, *want, "deleted row {i}");
        }
        b.parse_columns(4).unwrap();
        for (ci, frame) in b.column_frames.iter().enumerate() {
            match (&frame.decoded, &si.2[ci]) {
                (pks_format::pax::DecodedColumn::I64(got), want) => {
                    for (i, gv) in got.iter().enumerate() {
                        let (wv, is_null) = &want[i];
                        if *is_null {
                            assert_eq!(gv, &None, "i64 col{ci} row{i} must be null");
                        } else {
                            match (gv, wv) {
                                (Some(g), ColumnValue::I64(w)) => {
                                    assert_eq!(g, w, "i64 col{ci} row{i}")
                                }
                                other => panic!("i64 col{ci} row{i} mismatch: {other:?}"),
                            }
                        }
                    }
                }
                (pks_format::pax::DecodedColumn::Str(got), want) => {
                    for (i, gv) in got.iter().enumerate() {
                        let (wv, is_null) = &want[i];
                        if *is_null {
                            assert_eq!(gv, &None, "str col{ci} row{i} must be null");
                        } else {
                            match (gv, wv) {
                                (Some(g), ColumnValue::Str(w)) => {
                                    assert_eq!(g, w, "str col{ci} row{i}")
                                }
                                other => panic!("str col{ci} row{i} mismatch: {other:?}"),
                            }
                        }
                    }
                }
                (pks_format::pax::DecodedColumn::F64(got), want) => {
                    for (i, gv) in got.iter().enumerate() {
                        let (wv, is_null) = &want[i];
                        if *is_null {
                            assert_eq!(gv, &None, "f64 col{ci} row{i} must be null");
                        } else {
                            match (gv, wv) {
                                (Some(g), ColumnValue::F64(w)) => {
                                    // NaN payload 逐位保真（§7.9 点名歧义关闭的延伸验证）
                                    assert_eq!(
                                        g.to_bits(),
                                        w.to_bits(),
                                        "f64 col{ci} row{i} bitwise"
                                    );
                                }
                                other => panic!("f64 col{ci} row{i} mismatch: {other:?}"),
                            }
                        }
                    }
                }
                (pks_format::pax::DecodedColumn::Decimal { values: got, .. }, want) => {
                    for (i, gv) in got.iter().enumerate() {
                        let (wv, is_null) = &want[i];
                        if *is_null {
                            assert_eq!(gv, &None, "dec col{ci} row{i} must be null");
                        } else {
                            match (gv, wv) {
                                (Some(g), ColumnValue::Decimal128(w, _)) => {
                                    assert_eq!(g, w, "dec col{ci} row{i}")
                                }
                                other => panic!("dec col{ci} row{i} mismatch: {other:?}"),
                            }
                        }
                    }
                }
                other => panic!("col{ci} variant mismatch: {:?}", other.0),
            }
        }
    }
}

fn pr_ref_len(si: &(Vec<i64>, Vec<bool>, Vec<Vec<ColumnValue>>)) -> u32 {
    si.1.len() as u32
}
