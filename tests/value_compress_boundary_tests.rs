//! BugHunt Round 01 — value_compress 边界/异常驱动测试
//!
//! 目标：测出真实 bug（不止覆盖率）。聚焦六维度中的【边界】与【异常】。
//! 核心不变量：对所有输入 x，`decompress(compress(x)) == Some(x)` 必须成立。

use pks_db::storage::value_compress::{COMPRESS_MAGIC, compress, decompress, is_compressed};

// =========================================================================
// BUG #1：首字节为 COMPRESS_MAGIC(0xFF) 的大块不可压缩数据 → 往返数据损坏
// -------------------------------------------------------------------------
// compress 对压缩比差（ratio >= MIN_RATIO）的数据原样返回（不加 magic），
// 但 decompress 只看首字节 == 0xFF 就判定为压缩数据并尝试 LZ4 解压，失败返回 None。
// 于是「首字节恰好为 0xFF 且不可压缩」的数据在 compress→decompress 往返中被丢失。
// 这违反核心不变量 decompress(compress(x)) == Some(x)。
// =========================================================================

/// 构造「首字节 0xFF + 高熵不可压缩 + 体积 >= threshold(128)」的数据，
/// 断言往返必须成功（当前源码会失败 → 暴露 bug）。
#[test]
fn bughunt_magic_byte_incompressible_large_round_trip_corrupts() {
    // Arrange：0xFF 开头，后接 0..0xFE 共 255 字节，整体 256 字节高熵不可压缩。
    let mut data = vec![0u8; 256];
    data[0] = COMPRESS_MAGIC;
    for i in 1..256 {
        data[i] = (i - 1) as u8; // 0..254
    }
    assert_eq!(data.len(), 256);
    assert_eq!(data[0], COMPRESS_MAGIC);

    // Act
    let stored = compress(&data);

    // 先确认这条数据确实走了「不压缩」分支（ratio 差），从而原样返回首字节 0xFF。
    // 这是触发 bug 的前提。
    let went_uncompressed = !is_compressed(&stored) || stored == data;
    eprintln!(
        "stored.len()={}, is_compressed={}, went_uncompressed={}",
        stored.len(),
        is_compressed(&stored),
        went_uncompressed
    );

    // 核心不变量断言：无论是否压缩，往返必须还原原始数据。
    let restored = decompress(&stored);
    assert_eq!(
        restored,
        Some(data.clone()),
        "BUG: 首字节为 0xFF 的不可压缩大数据在 compress→decompress 往返中被损坏/丢失"
    );
}

/// 即便数据被判定为「压缩」(is_compressed=true)，只要它实际是 LZ4 无法还原的误判，
/// decompress 也会返回 None。验证单字节 0xFF 的已知问题（当前为「已知限制」，
/// 本轮主张：这是不变量违反，应修复）。
#[test]
fn bughunt_single_magic_byte_round_trip_must_hold() {
    let data = [COMPRESS_MAGIC];
    let stored = compress(&data);
    // 不变量
    let restored = decompress(&stored);
    assert_eq!(
        restored,
        Some(data.to_vec()),
        "BUG: 单字节 0xFF 往返必须成功（compress/decompress 必须对任意输入可逆）"
    );
}

/// 边界：恰好 threshold(128) 字节、首字节 0xFF、不可压缩 → 往返必须成功。
#[test]
fn bughunt_at_threshold_magic_byte_round_trip() {
    let mut data = vec![0u8; 128];
    data[0] = COMPRESS_MAGIC;
    // 制造高熵：线性同余
    for i in 1..128 {
        data[i] = (i.wrapping_mul(131).wrapping_add(7)) as u8 ^ 0xAA;
    }
    let stored = compress(&data);
    let restored = decompress(&stored);
    assert_eq!(
        restored,
        Some(data.clone()),
        "BUG: threshold 边界 + 首字节 0xFF 不可压缩数据往返损坏"
    );
}

// =========================================================================
// 常规边界回归（确保不破坏已有正确行为）
// =========================================================================

#[test]
fn bughunt_empty_round_trip() {
    let data: Vec<u8> = vec![];
    assert_eq!(decompress(&compress(&data)), Some(data));
}

#[test]
fn bughunt_highly_compressible_large_round_trip() {
    let data = vec![0u8; 4096];
    let stored = compress(&data);
    assert!(is_compressed(&stored));
    assert_eq!(decompress(&stored), Some(data));
}

#[test]
fn bughunt_non_magic_first_byte_incompressible_round_trip() {
    // 首字节非 0xFF 的不可压缩大数据：往返应成功（回归保护）。
    let mut data: Vec<u8> = (0..=255u8).collect();
    data.resize(512, 0xAB);
    data[0] = 0x42;
    let stored = compress(&data);
    let restored = decompress(&stored);
    assert_eq!(restored, Some(data));
}

#[test]
fn bughunt_decompress_invalid_lz4_returns_none() {
    // 真正的损坏压缩数据（magic + 无效 LZ4）应返回 None。
    let invalid = [0xFFu8, 0x00, 0x00, 0x00, 0x00, 0xDE, 0xAD];
    assert!(decompress(&invalid).is_none());
}
