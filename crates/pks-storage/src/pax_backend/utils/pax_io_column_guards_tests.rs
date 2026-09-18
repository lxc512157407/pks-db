//! pax_io_column 守卫与 v4/v5 reader 分支批产（R21 洼地定点，llvm-cov 57%→）。
//!
//! 三类靶：
//! 1. 直读/跳列的 MAX_COL_DATA、raw_size、frame_len 守卫（不可信切片防线）；
//! 2. v4 fixed 各 PHYS 变体臂（经真实写路径生成帧后切片回读——手搓帧易错位）；
//! 3. 字典帧/变长 Bytes 臂 + 跳列的压缩/legacy 分支。

use crate::columnar_store::{ColumnBlock, ColumnValue};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::pax_backend::utils::pax_io::{write_pax_block_with, CompressionAlgo};
use crate::pax_backend::utils::pax_io_column::{
    read_column_block_from_slice, skip_column_block_from_slice,
};

/// 单列块字节 → 列帧切片（v3 块 = [crc32:4][row_count:4][keys:8n][deleted:n][columns...]）
fn column_frame(bytes: &[u8], rows: usize) -> &[u8] {
    let off = 8 + 9 * rows;
    &bytes[off..]
}

fn one_col_block(values: Vec<ColumnValue>) -> (PaxBlock, usize) {
    let rows = values.len();
    let mut block = PaxBlock::new(1);
    block.row_count = rows;
    block.keys = (0..rows as i64).collect();
    block.deleted = vec![false; rows];
    block.columns = vec![ColumnBlock::from_values(values)];
    (block, rows)
}

/// 写单列块（指定算法）返回整块字节
fn write_one_col(values: Vec<ColumnValue>, algo: CompressionAlgo) -> Vec<u8> {
    let (block, _) = one_col_block(values);
    let mut bytes = Vec::new();
    write_pax_block_with(&mut bytes, &block, algo).expect("写块");
    bytes
}

/// MAX_COL_DATA 守卫（直读）：data_count > 1M → InvalidData "too large"。
#[test]
fn read_guard_data_count_too_large() {
    let mut frame = Vec::new();
    frame.extend_from_slice(&(1u32 << 21).to_le_bytes()); // 2M > 1M
    let err = read_column_block_from_slice(&frame).map(|_| 0usize).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("too large"));
}

/// MAX_COL_DATA 守卫（跳列）。
#[test]
fn skip_guard_data_count_too_large() {
    let mut frame = Vec::new();
    frame.extend_from_slice(&(1u32 << 21).to_le_bytes());
    let err = skip_column_block_from_slice(&frame).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("too large"));
}

/// v4 各 PHYS 定宽变体臂：经真实写路径生成帧 → 切片直读 → 逐值回读。
#[test]
fn v4_fixed_phys_family_roundtrips() {
    let n = 5usize;
    // (构造列, 抽查下标→期望值)
    let cases: Vec<(Vec<ColumnValue>, usize, ColumnValue)> = vec![
        (
            vec![
                ColumnValue::I32(-7),
                ColumnValue::I32(0),
                ColumnValue::I32(i32::MAX),
                ColumnValue::I32(3),
                ColumnValue::I32(-3),
            ],
            2,
            ColumnValue::I32(i32::MAX),
        ),
        (
            vec![
                ColumnValue::U32(0),
                ColumnValue::U32(u32::MAX),
                ColumnValue::U32(7),
                ColumnValue::U32(8),
                ColumnValue::U32(9),
            ],
            1,
            ColumnValue::U32(u32::MAX),
        ),
        (
            vec![
                ColumnValue::U64(0),
                ColumnValue::U64(1),
                ColumnValue::U64(u64::MAX),
                ColumnValue::U64(3),
                ColumnValue::U64(4),
            ],
            2,
            ColumnValue::U64(u64::MAX),
        ),
        (
            vec![
                ColumnValue::Date(0),
                ColumnValue::Date(1),
                ColumnValue::Date(19000),
                ColumnValue::Date(3),
                ColumnValue::Date(4),
            ],
            2,
            ColumnValue::Date(19000),
        ),
        (
            vec![
                ColumnValue::Time(0),
                ColumnValue::Time(1),
                ColumnValue::Time(86_399_999_999_999),
                ColumnValue::Time(3),
                ColumnValue::Time(4),
            ],
            2,
            ColumnValue::Time(86_399_999_999_999),
        ),
        (
            vec![
                ColumnValue::Timestamp(0),
                ColumnValue::Timestamp(1),
                ColumnValue::Timestamp(1_700_000_000_000_000),
                ColumnValue::Timestamp(3),
                ColumnValue::Timestamp(4),
            ],
            2,
            ColumnValue::Timestamp(1_700_000_000_000_000),
        ),
        (
            vec![
                ColumnValue::Bool(true),
                ColumnValue::Bool(false),
                ColumnValue::Bool(true),
                ColumnValue::Bool(false),
                ColumnValue::Bool(true),
            ],
            1,
            ColumnValue::Bool(false),
        ),
    ];
    for (values, idx, expect) in cases {
        let bytes = write_one_col(values.clone(), CompressionAlgo::None);
        let frame = column_frame(&bytes, n);
        let (col, consumed) = read_column_block_from_slice(frame).expect("列读回");
        assert!(consumed <= frame.len());
        for i in 0..n {
            assert_eq!(col.get(i), Some(values[i].clone()), "{:?} row {i}", values[0]);
        }
        assert_eq!(col.get(idx), Some(expect));
    }
}

/// 字典帧臂（低 NDV 串列）：v4 dict 写读往返。
#[test]
fn v4_dict_roundtrip_low_ndv() {
    let values: Vec<ColumnValue> = (0..64)
        .map(|i| ColumnValue::Str(if i % 2 == 0 { "alpha" } else { "beta" }.into()))
        .collect();
    let bytes = write_one_col(values.clone(), CompressionAlgo::None);
    let frame = column_frame(&bytes, 64);
    let (col, _) = read_column_block_from_slice(frame).expect("字典列读回");
    assert_eq!(col.get(0), Some(ColumnValue::Str("alpha".into())));
    assert_eq!(col.get(63), Some(ColumnValue::Str("beta".into())));
}

/// 变长 Bytes 臂：PHYS_BYTES v4 var 写读往返。
#[test]
fn v4_var_bytes_roundtrip() {
    let values: Vec<ColumnValue> = vec![
        ColumnValue::Bytes(vec![1]),
        ColumnValue::Bytes(vec![2, 2]),
        ColumnValue::Bytes(vec![3, 3, 3]),
        ColumnValue::Bytes(vec![]),
        ColumnValue::Bytes(vec![5, 5, 5, 5]),
    ];
    let bytes = write_one_col(values.clone(), CompressionAlgo::None);
    let frame = column_frame(&bytes, 5);
    let (col, _) = read_column_block_from_slice(frame).expect("Bytes 列读回");
    for (i, v) in values.iter().enumerate() {
        assert_eq!(col.get(i), Some(v.clone()), "row {i}");
    }
}

/// 跳列压缩臂：投影 [I8-Lz4, I64] 的第 2 列 → 第 1 列走 enc_tag 4/5 帧头跳过。
#[test]
fn skip_compressed_column_arm() {
    let mut block = PaxBlock::new(2);
    block.row_count = 300;
    block.keys = (0..300i64).collect();
    block.deleted = vec![false; 300];
    block.columns = vec![
        ColumnBlock::from_values(
            (0..300i32).map(|i| ColumnValue::I8((i % 128 - 64) as i8)).collect(),
        ),
        ColumnBlock::from_values((0..300i64).map(ColumnValue::I64).collect()),
    ];
    let mut bytes = Vec::new();
    write_pax_block_with(&mut bytes, &block, CompressionAlgo::Lz4).expect("写块");

    // 列 1 起点未知（列 0 帧长可变）——直接用 read_pax_block_parallel 投影语义等价验证：
    // 此处改为直测 skip：取列 0 帧起点 = 4 + 8*300 + 300
    let col0 = &bytes[4 + 8 * 300 + 300..];
    let skipped = skip_column_block_from_slice(col0).expect("压缩列跳过");
    assert!(skipped > 0 && skipped <= col0.len());
}

/// 跳列 legacy 臂：algo=None 的 I8 列（enc_tag 0 legacy cv 流）→ 逐值跳过 + bitmap + zone map。
#[test]
fn skip_legacy_column_arm() {
    let bytes = write_one_col(
        (0..40i32).map(|i| ColumnValue::I8((i % 64) as i8)).collect(),
        CompressionAlgo::None,
    );
    let col0 = column_frame(&bytes, 40);
    let skipped = skip_column_block_from_slice(col0).expect("legacy 列跳过");
    assert!(skipped > 0 && skipped <= col0.len());
}

/// 直读压缩列：Lz4/Zstd 列帧经 read_column_block_from_slice（非两阶段任务路径）。
#[test]
fn read_compressed_columns_direct() {
    // Lz4 列帧直读
    let lz4_bytes = write_one_col(
        (0..300i32).map(|i| ColumnValue::I8((i % 128 - 64) as i8)).collect(),
        CompressionAlgo::Lz4,
    );
    let lz4_frame = column_frame(&lz4_bytes, 300);
    let (col, _) = read_column_block_from_slice(lz4_frame).expect("Lz4 列直读");
    assert_eq!(col.get(0), Some(ColumnValue::Str("I8(-64)".into())));

    // Zstd 列帧直读
    let zstd_bytes = write_one_col(
        (0..400i32).map(|i| ColumnValue::I8((i % 200 - 100) as i8)).collect(),
        CompressionAlgo::Zstd,
    );
    let zstd_frame = column_frame(&zstd_bytes, 400);
    let (col, _) = read_column_block_from_slice(zstd_frame).expect("Zstd 列直读");
    assert_eq!(col.get(199), Some(ColumnValue::Str("I8(99)".into())));
}

/// ZSTD 尺寸失配守卫：raw_size 篡改 → "size mismatch"。
#[test]
fn read_zstd_size_mismatch_guard() {
    let zstd_bytes = write_one_col(
        (0..400i32).map(|i| ColumnValue::I8((i % 200 - 100) as i8)).collect(),
        CompressionAlgo::Zstd,
    );
    let mut frame = column_frame(&zstd_bytes, 400).to_vec();
    // 布局 [dc:4][enc:4][raw_size:4][comp:4][body]——raw_size 在偏移 8
    frame[8] ^= 0x01;
    let err = read_column_block_from_slice(&frame).map(|_| 0usize).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    let msg = err.to_string();
    assert!(msg.contains("mismatch") || msg.contains("Invalid") || msg.contains("decompress"),
        "实际: {msg}");
}

/// LZ4 raw_size 超界守卫：raw_size > 256MB → Err "too large"。
#[test]
fn read_lz4_raw_size_guard() {
    let mut frame = Vec::new();
    frame.extend_from_slice(&1u32.to_le_bytes()); // data_count
    frame.extend_from_slice(&4u32.to_le_bytes()); // enc_tag LZ4
    frame.extend_from_slice(&(1u32 << 29).to_le_bytes()); // raw_size = 512MB
    frame.extend_from_slice(&0u32.to_le_bytes()); // comp_size
    let err = read_column_block_from_slice(&frame).map(|_| 0usize).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("too large"));
}

/// 跳列 v4 帧长非法守卫：frame_len=0 → Err "invalid"。
#[test]
fn skip_v4_frame_len_invalid_guard() {
    let mut frame = Vec::new();
    frame.extend_from_slice(&1u32.to_le_bytes()); // data_count
    frame.extend_from_slice(&6u32.to_le_bytes()); // enc_tag V4_FIXED
    frame.extend_from_slice(&0u32.to_le_bytes()); // frame_len = 0 → 非法
    let err = skip_column_block_from_slice(&frame).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("invalid"));
}

/// F32 无 v4 fixed/forbp 变体 → legacy CV_STRING Debug 字符串化往返（write_cv_to_vec
/// "暂用" 兼容契约），顺带覆盖 legacy 解析臂（parse_uncompressed_column_from_pos）。
#[test]
fn legacy_f32_debug_stringify_roundtrip() {
    let values: Vec<ColumnValue> = vec![
        ColumnValue::F32(0.5),
        ColumnValue::F32(-1.5),
        ColumnValue::F32(2.25),
        ColumnValue::F32(3.0),
        ColumnValue::F32(-4.0),
    ];
    let bytes = write_one_col(values, CompressionAlgo::None);
    let frame = column_frame(&bytes, 5);
    let (col, _) = read_column_block_from_slice(frame).expect("legacy F32 列读回");
    assert_eq!(col.get(0), Some(ColumnValue::Str("F32(0.5)".into())));
    assert_eq!(col.get(1), Some(ColumnValue::Str("F32(-1.5)".into())));
}

