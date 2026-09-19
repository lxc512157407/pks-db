//! 块读 roundtrip（原"两阶段列读"模块，BATCH1-🔴-6 后重定位）。
//!
//! BATCH1-🔴-4/6 修复:原模块头描述的"write_column_block_with 的 v4 帧构建
//! 失败落 legacy tag 流，再经 try_write_compressed 包 COMP_TAG 帧"路径已随
//! Phase A-4/A-6 删除（写侧回退道 + 读侧 enc 4/5 两阶段机制均不存在）。
//! ColumnParseTask::Lz4/Zstd 解压臂删除后，本文件保留的是**块级读写
//! roundtrip**契约：write_pax_block_with → read_pax_block_parallel 的
//! 全列/投影双语义（服务对象 = 现役 v4 帧 + 块帧 CRC 层）。
//! 两个 I8 探针测试（two_phase_i8_column_*）随 COMP_TAG 路径删除——
//! I8 已入 v4 帧（PHYS 13），类型保真断言归 r31_new_variants_roundtrip。

use crate::columnar_store::{ColumnBlock, ColumnValue};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::pax_backend::utils::pax_io::{write_pax_block_with, CompressionAlgo};
use crate::pax_backend::utils::pax_io_column::read_pax_block_parallel;

fn make_block(rows: usize) -> PaxBlock {
    let mut block = PaxBlock::new(1);
    block.row_count = rows;
    block.keys = (0..rows as i64).collect();
    block.deleted = vec![false; rows];
    // Decimal128：16B 定宽，v4-fixed 帧覆盖（曾是最宽定宽变体的代表样本）
    block.columns = vec![ColumnBlock::from_values(
        (0..rows as i128).map(|i| ColumnValue::Decimal128(i * 7919, 0)).collect(),
    )];
    block
}

fn verify_roundtrip(bytes: &[u8], rows: usize) {
    // v3+ 块帧 = [crc32:u32][payload]——read_pax_block_parallel 吃裸 payload，跳 4B CRC
    let payload = &bytes[4..];
    let (block, consumed) =
        read_pax_block_parallel(payload, 1, None).expect("块读回");
    assert!(consumed <= payload.len());
    assert_eq!(block.row_count, rows, "行数守恒");
    assert_eq!(block.keys, (0..rows as i64).collect::<Vec<_>>(), "keys 守恒");
    let col = block.columns.first().expect("列存在");
    for i in [0, rows / 2, rows - 1] {
        let expect = ColumnValue::Decimal128((i as i128) * 7919, 0);
        assert_eq!(col.get(i), Some(expect), "row {i} 值守恒");
    }
}

/// Lz4 算法参数下块读写 roundtrip（v4 帧 region 压缩恒 zstd，algo 仅作
/// API 兼容参数传递——见 pax_io.rs BATCH1-🔴-5）。
#[test]
fn block_roundtrip_algo_lz4() {
    let block = make_block(64);
    let mut bytes = Vec::new();
    write_pax_block_with(&mut bytes, &block, CompressionAlgo::Lz4).expect("写块");
    assert!(bytes.len() > 4);
    verify_roundtrip(&bytes, 64);
}

/// Zstd 算法参数下块读写 roundtrip。
#[test]
fn block_roundtrip_algo_zstd() {
    let block = make_block(96);
    let mut bytes = Vec::new();
    write_pax_block_with(&mut bytes, &block, CompressionAlgo::Zstd).expect("写块");
    verify_roundtrip(&bytes, 96);
}

/// projected 投影剪枝：双列块只解投影列，非投影列空占位（列序保持）。
#[test]
fn projected_skips_non_projected() {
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
