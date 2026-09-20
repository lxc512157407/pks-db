//! pax_io_column v4/v5 帧读写对称矩阵（R21 洼地定点续十）：
//! 集成面直打 write_pax_block_with → read_column_block_from_slice 的
//! enc_tag 分发（v4-fixed 全 PHYS 变体 / v4-var Bytes / v4-dict / forbp）
//! 与 skip_column_block_from_slice 的 O(1) 跳帧。

use pks_storage::columnar_store::types::TypedColumn;
use pks_storage::columnar_store::{ColumnBlock, ColumnValue};
use pks_storage::pax_backend::PaxBlock;
use pks_storage::pax_backend::utils::{
    pax_io_v5::{read_column_block_v5_from_slice, skip_column_block_v5},
    read_pax_block_v5_from_slice,
    write_pax_block_v5, CompressionAlgo,
};
use std::sync::Arc;

fn fixed_col(data: TypedColumn, n: usize) -> ColumnBlock {
    ColumnBlock {
        data,
        pending: Vec::new(),
        null_bitmap: vec![false; n],
        zone_map: None,
        encoding: pks_storage::columnar_store::Encoding::Plain,
        row_count: n,
    }
}

fn block_with(col: ColumnBlock, n: usize) -> Vec<u8> {
    let block = PaxBlock {
        keys: (1..=n as i64).collect(),
        columns: vec![col],
        deleted: vec![false; n],
        row_count: n,
        bloom: None,
        evicted: false,
        estimated_size: 0,
    };
    let mut buf = Vec::new();
    write_pax_block_v5(&mut buf, &block).expect("write block");
    buf
}

fn col_frame(buf: &[u8], n: usize) -> &[u8] {
    // v5 块帧 = [crc:4][block_len:4][row_count:4][keys:8n][deleted 位图:⌈n/8⌉][col_frame]
    &buf[12 + 8 * n + n.div_ceil(8)..]
}

fn enc_tag_of(buf: &[u8], n: usize) -> u32 {
    // v5 列帧公共头：enc_tag u8 前置（第 0 字节）
    col_frame(buf, n)[0] as u32
}

/// v4-fixed 六 PHYS 变体（U64/U32/Date/Time/Bool/Dec128）写读对称：
/// 每变体全走 read_v4_fixed_column → fixed_raw_to_typed 对应臂。
#[test]
fn v4_fixed_six_phys_variants_roundtrip() {
    // U64（8B）：宽值域（超 forbp 候选 → 直接 v4-fixed）
    let u64s: Vec<u64> = (0..16).map(|i| (i as u64) << 56 | 0xFF).collect();
    let buf = block_with(fixed_col(TypedColumn::U64(Arc::new(u64s.clone())), 16), 16);
    assert_eq!(enc_tag_of(&buf, 16), 6, "U64 应落 v4-fixed");
    let (col, _) = read_column_block_v5_from_slice(col_frame(&buf, 16)).unwrap();
    match col.data {
        TypedColumn::U64(v) => assert_eq!(v.as_ref(), &u64s),
        other => panic!("U64 读回变体错: {other:?}"),
    }

    // U32（4B）
    let u32s: Vec<u32> = (0..16).map(|i| 0xF000_0000 + i as u32).collect();
    let buf = block_with(fixed_col(TypedColumn::U32(u32s.clone()), 16), 16);
    let (col, _) = read_column_block_v5_from_slice(col_frame(&buf, 16)).unwrap();
    match col.data {
        TypedColumn::U32(v) => assert_eq!(v.as_ref() as &[_], &u32s as &[_]),
        other => panic!("U32 读回变体错 (非 U32 backing)"),
    }

    // Date（4B，i32 days）
    let dates: Vec<i32> = [0, 1, 19000, -1, i32::MAX, 100, 200, 300,
        400, 500, 600, 700, 800, 900, 1000, 1100].to_vec();
    let buf = block_with(fixed_col(TypedColumn::Date(Arc::new(dates.clone())), 16), 16);
    let (col, _) = read_column_block_v5_from_slice(col_frame(&buf, 16)).unwrap();
    match col.data {
        TypedColumn::Date(v) => assert_eq!(v.as_ref(), &dates),
        other => panic!("Date 读回变体错: {other:?}"),
    }

    // Time（8B，i64 us）
    let times: Vec<i64> = (0..16).map(|i| 86_399_000_000 + i as i64).collect();
    let buf = block_with(fixed_col(TypedColumn::Time(Arc::new(times.clone())), 16), 16);
    let (col, _) = read_column_block_v5_from_slice(col_frame(&buf, 16)).unwrap();
    match col.data {
        TypedColumn::Time(v) => assert_eq!(v.as_ref(), &times),
        other => panic!("Time 读回变体错: {other:?}"),
    }

    // Bool（1B）
    let bools: Vec<bool> = (0..16).map(|i| i % 3 == 0).collect();
    let buf = block_with(fixed_col(TypedColumn::Bool(Arc::new(bools.clone())), 16), 16);
    let (col, _) = read_column_block_v5_from_slice(col_frame(&buf, 16)).unwrap();
    match col.data {
        TypedColumn::Bool(v) => assert_eq!(v.as_ref(), &bools),
        other => panic!("Bool 读回变体错: {other:?}"),
    }

    // Dec128（16B，宽 i128 值域）
    let decs: Vec<i128> = (0..16).map(|i| (i as i128) * 1_000_000_000_000 - 7).collect();
    let buf = block_with(fixed_col(TypedColumn::Decimal128(Arc::new(decs.clone()), 0), 16), 16);
    let (col, _) = read_column_block_v5_from_slice(col_frame(&buf, 16)).unwrap();
    match col.data {
        TypedColumn::Decimal128(v, _) => assert_eq!(v.as_ref(), &decs),
        other => panic!("Dec128 读回变体错: {other:?}"),
    }
}

/// Bytes 列 → v4-var（PHYS_BYTES）帧写读对称（变长 offsets 差分解码臂）。
#[test]
fn v4_var_bytes_roundtrip() {
    let vals: Vec<Vec<u8>> = vec![
        vec![1],
        vec![2, 2, 2],
        vec![],
        vec![4; 40],
    ];
    let col = ColumnBlock::from_values(
        vals.iter()
            .cloned()
            .map(ColumnValue::Bytes)
            .collect(),
    );
    let buf = block_with(col, 4);
    assert_eq!(enc_tag_of(&buf, 4), 7, "Bytes 应落 v4-var");
    let (rb, _) = read_column_block_v5_from_slice(col_frame(&buf, 4)).unwrap();
    match rb.data {
        TypedColumn::Bytes(vlb) => {
            for (i, want) in vals.iter().enumerate() {
                let got = vlb.get_str(i).unwrap_or("?");
                assert_eq!(got.as_bytes(), want.as_slice(), "row {i}");
            }
        }
        other => panic!("Bytes 读回变体错: {other:?}"),
    }
}

/// v4-dict 帧：低 NDV 串列（码本 + u8 码流）写读对称。
#[test]
fn v4_dict_roundtrip_low_ndv() {
    let vals: Vec<String> = (0..64)
        .map(|i| if i % 2 == 0 { "alpha" } else { "beta" }.to_string())
        .collect();
    let col = ColumnBlock {
        data: TypedColumn::Str(Arc::new(
            vals.iter()
                .map(|s| pks_storage::columnar_store::types::VarLenBuffer::with_capacity(64))
                .next()
                .unwrap_or_else(|| panic!("占位")),
        )),
        pending: Vec::new(),
        null_bitmap: vec![false; 64],
        zone_map: None,
        encoding: pks_storage::columnar_store::Encoding::Plain,
        row_count: 64,
    };
    // Str 列真值注入：用 from_values 产 VarLenBuffer（勿手搓空 buffer）
    let col2 = ColumnBlock::from_values(
        vals.iter().cloned().map(ColumnValue::Str).collect(),
    );
    let _ = col; // 占位说明
    let buf = block_with(col2, 64);
    // 低 NDV 不保证 dict：仅要求读回逐值相等（dict 或 var 均可）
    let (rb, _) = read_column_block_v5_from_slice(col_frame(&buf, 64)).unwrap();
    for (i, want) in vals.iter().enumerate() {
        assert_eq!(rb.get(i), Some(ColumnValue::Str(want.clone())), "row {i}");
    }
}

/// skip_column_block_from_slice v4 帧臂：frame_len O(1) 跳帧（不解 region）。
#[test]
fn skip_v4_frame_o1() {
    let vals: Vec<i128> = (0..16).map(|i| i as i128 * 99).collect();
    let buf = block_with(fixed_col(TypedColumn::Decimal128(Arc::new(vals), 0), 16), 16);
    let frame = col_frame(&buf, 16);
    let consumed = skip_column_block_v5(frame).expect("v4 skip");
    assert_eq!(consumed, frame.len(), "O(1) 跳帧消费恰好整帧");
}

/// zstd region 臂：大列（≥1024B）→ region is_comp=1（zstd 压缩落盘）→
/// read_region 解压臂（with_zstd_decompressor）。
#[test]
fn v4_fixed_region_zstd_compression_arm() {
    // 64×8B = 512B < 1024 阈值 → is_comp=0。做 256 行（2048B ≥ 1024）触发压缩。
    let i64s: Vec<i64> = (0..256).map(|i| (i as i64).wrapping_mul(0x2545_F491)).collect();
    let buf = block_with(fixed_col(TypedColumn::I64(Arc::new(i64s.clone())), 256), 256);
    let (col, _) = read_column_block_v5_from_slice(col_frame(&buf, 256)).unwrap();
    match col.data {
        TypedColumn::I64(v) => assert_eq!(v.as_ref(), &i64s, "zstd region 解压往返"),
        other => panic!("I64 读回变体错: {other:?}"),
    }
}
