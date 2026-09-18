//! 两阶段列读（LZ4/Zstd COMP_TAG 4/5）写读往返（R21 洼地定点）。
//!
//! legacy 压缩帧路径：write_column_block_with 的 v4 帧构建失败（罕见变体）
//! 才落 legacy tag 流，再经 try_write_compressed 包 COMP_TAG 帧——读侧
//! read_pax_block_parallel 的 ColumnParseTask::Lz4/Zstd 两阶段解压路径。
//! 帧对齐契约（P5 修复）：压缩帧 = [data_count][COMP_TAG][raw_size][comp_size]
//! [body]，body = 去 8B 头的 cv_buf+bitmap+zm。

use crate::columnar_store::{ColumnBlock, ColumnValue};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::pax_backend::utils::pax_io::{write_pax_block_with, CompressionAlgo};
use crate::pax_backend::utils::pax_io_column::read_pax_block_parallel;

fn make_legacy_block(rows: usize) -> PaxBlock {
    let mut block = PaxBlock::new(1);
    block.row_count = rows;
    block.keys = (0..rows as i64).collect();
    block.deleted = vec![false; rows];
    // Decimal128：罕见变体，v4 定宽帧不覆盖 → legacy cv 流
    block.columns = vec![ColumnBlock::from_values(
        (0..rows as i128).map(|i| ColumnValue::Decimal128(i * 7919, 0)).collect(),
    )];
    block
}

fn verify_roundtrip(bytes: &[u8], rows: usize) {
    // v3 帧 = [crc32:u32][payload]——read_pax_block_parallel 吃裸 payload，跳 4B CRC
    let payload = &bytes[4..];
    let (block, consumed) =
        read_pax_block_parallel(payload, 1, None).expect("两阶段读回");
    assert!(consumed <= payload.len());
    assert_eq!(block.row_count, rows, "行数守恒");
    assert_eq!(block.keys, (0..rows as i64).collect::<Vec<_>>(), "keys 守恒");
    let col = block.columns.first().expect("列存在");
    for i in [0, rows / 2, rows - 1] {
        let expect = ColumnValue::Decimal128((i as i128) * 7919, 0);
        assert_eq!(col.get(i), Some(expect), "row {i} 值守恒");
    }
}

/// LZ4 两阶段：写侧 COMP_TAG_LZ4(4) 帧 → 读侧 ColumnParseTask::Lz4 rayon 解压。
#[test]
fn two_phase_lz4_roundtrip() {
    let block = make_legacy_block(64);
    let mut bytes = Vec::new();
    write_pax_block_with(&mut bytes, &block, CompressionAlgo::Lz4).expect("写块");
    assert!(bytes.len() > 4);
    verify_roundtrip(&bytes, 64);
}

/// Zstd 两阶段：写侧 COMP_TAG_ZSTD(5) 帧 → 读侧 ColumnParseTask::Zstd 解压。
#[test]
fn two_phase_zstd_roundtrip() {
    let block = make_legacy_block(96);
    let mut bytes = Vec::new();
    write_pax_block_with(&mut bytes, &block, CompressionAlgo::Zstd).expect("写块");
    verify_roundtrip(&bytes, 96);
}

/// projected 投影剪枝：双列块只解投影列，非投影列空占位（列序保持）。
#[test]
fn two_phase_projected_skips_non_projected() {
    let mut block = PaxBlock::new(2);
    block.row_count = 64;
    block.keys = (0..64i64).collect();
    block.deleted = vec![false; 64];
    block.columns = vec![
        ColumnBlock::from_values(
            (0..64i128).map(|i| ColumnValue::Decimal128(i * 7919, 0)).collect(),
        ),
        ColumnBlock::from_values((0..64i64).map(ColumnValue::I64).collect()),
    ];
    let mut bytes = Vec::new();
    write_pax_block_with(&mut bytes, &block, CompressionAlgo::Zstd).expect("写块");

    let payload = &bytes[4..];
    let (block, _) =
        read_pax_block_parallel(payload, 2, Some(&[0])).expect("投影读回");
    assert_eq!(block.row_count, 64);
    // 列 0 完整解出
    assert_eq!(
        block.columns[0].get(31),
        Some(ColumnValue::Decimal128(31 * 7919, 0))
    );
    // 列 1 非投影 → 空占位（ColumnBlock::empty()：row_count=0，投影消费方
    // 按索引取列，行数走块级元数据——跳帧不解压的零拷贝契约）
    assert_eq!(block.columns[1].row_count, 0, "占位列零行（empty 槽位契约）");
}

/// COMP_TAG 4/5 两阶段读路径真踩中：窄整型列（I8）不在 v4 fixed/forbp/字典/变长
/// 任何一档 → write_column_block_with 落 legacy cv 流 → algo=Lz4 包 COMP_TAG 帧
/// → read_pax_block_parallel 的 ColumnParseTask::Lz4 rayon 解压路径。
/// 值契约：legacy 写侧对 v4 外变体统一 CV_STRING + Debug 格式化（pax_io.rs
/// write_cv_to_vec "暂用" 注释），读回 Str("I8(-64)")——钉死该兼容语义。
#[test]
fn two_phase_i8_column_hits_compressed_task_path() {
    let mut block = PaxBlock::new(1);
    block.row_count = 300;
    block.keys = (0..300i64).collect();
    block.deleted = vec![false; 300];
    block.columns = vec![ColumnBlock::from_values(
        (0..300i32).map(|i| ColumnValue::I8((i % 128 - 64) as i8)).collect(),
    )];
    let mut bytes = Vec::new();
    write_pax_block_with(&mut bytes, &block, CompressionAlgo::Lz4).expect("写块");

    let payload = &bytes[4..];
    let (back, _) = read_pax_block_parallel(payload, 1, None).expect("两阶段读回");
    assert_eq!(back.row_count, 300);
    let col = &back.columns[0];
    // legacy 兼容契约：v4 外变体 Debug 字符串化往返
    assert_eq!(col.get(0), Some(ColumnValue::Str("I8(-64)".into())));
    assert_eq!(
        col.get(299),
        Some(ColumnValue::Str("I8(-21)".into())),
        "299 % 128 = 43, 43 - 64 = -21"
    );
}

/// Zstd 臂对偶：I8 列 + CompressionAlgo::Zstd → COMP_TAG_ZSTD(5) 帧 →
/// ColumnParseTask::Zstd rayon 解压（与 Lz4 探针同构，覆盖 enqueue+execute 双臂）。
#[test]
fn two_phase_i8_column_zstd_roundtrip() {
    let mut block = PaxBlock::new(1);
    block.row_count = 400;
    block.keys = (0..400i64).collect();
    block.deleted = vec![false; 400];
    block.columns = vec![ColumnBlock::from_values(
        (0..400i32).map(|i| ColumnValue::I8((i % 200 - 100) as i8)).collect(),
    )];
    let mut bytes = Vec::new();
    write_pax_block_with(&mut bytes, &block, CompressionAlgo::Zstd).expect("写块");

    let payload = &bytes[4..];
    let (back, _) = read_pax_block_parallel(payload, 1, None).expect("两阶段读回");
    assert_eq!(back.row_count, 400);
    let col = &back.columns[0];
    // legacy 兼容契约：Debug 字符串化（i=0 → -100；i=199 → 99）
    assert_eq!(col.get(0), Some(ColumnValue::Str("I8(-100)".into())));
    assert_eq!(col.get(199), Some(ColumnValue::Str("I8(99)".into())));
}
