//! RleCompressor 边界变异测试
//!
//! 测试各种边界条件和变异输入

use pks_db::storage::pipeline_core::compress::{Compressor, RleCompressor};

/// 变异：交替字节（ABABAB...）
#[test]
fn mutation_alternating_bytes() {
    let c = RleCompressor::new();
    let input: Vec<u8> = (0..100)
        .map(|i| if i % 2 == 0 { 0xAA } else { 0xBB })
        .collect();
    let compressed = c.compress(&input).unwrap();
    let decompressed = c.decompress(&compressed).unwrap();
    assert_eq!(decompressed, input);
}

/// 变异：三字节循环（ABCABC...）
#[test]
fn mutation_three_byte_cycle() {
    let c = RleCompressor::new();
    let input: Vec<u8> = (0..150)
        .map(|i| match i % 3 {
            0 => 0x01,
            1 => 0x02,
            _ => 0x03,
        })
        .collect();
    let compressed = c.compress(&input).unwrap();
    let decompressed = c.decompress(&compressed).unwrap();
    assert_eq!(decompressed, input);
}

/// 变异：渐增序列（0,1,2,3,...）
#[test]
fn mutation_increasing_sequence() {
    let c = RleCompressor::new();
    let input: Vec<u8> = (0..255).collect();
    let compressed = c.compress(&input).unwrap();
    // 无重复，应标记为未压缩
    assert_eq!(compressed[0], 0xFF);
    let decompressed = c.decompress(&compressed).unwrap();
    assert_eq!(decompressed, input);
}

/// 变异：单字节重复 256 次（跨越计数边界）
#[test]
fn mutation_256_repeats_cross_boundary() {
    let c = RleCompressor::new();
    let input = vec![0x42u8; 256];
    let compressed = c.compress(&input).unwrap();
    let decompressed = c.decompress(&compressed).unwrap();
    assert_eq!(decompressed, input);
    // 应分成两段：[255, 0x42] + [1, 0x42]
    assert_eq!(compressed[0], 0x00); // 已压缩标记
}

/// 变异：单字节重复 511 次（2*255+1）
#[test]
fn mutation_511_repeats() {
    let c = RleCompressor::new();
    let input = vec![0x55u8; 511];
    let compressed = c.compress(&input).unwrap();
    let decompressed = c.decompress(&compressed).unwrap();
    assert_eq!(decompressed, input);
}

/// 变异：0xFF 字节重复（避免与压缩标记混淆）
#[test]
fn mutation_0xff_repeats() {
    let c = RleCompressor::new();
    let input = vec![0xFFu8; 100];
    let compressed = c.compress(&input).unwrap();
    let decompressed = c.decompress(&compressed).unwrap();
    assert_eq!(decompressed, input);
}

/// 变异：0x00 字节重复
#[test]
fn mutation_0x00_repeats() {
    let c = RleCompressor::new();
    let input = vec![0x00u8; 100];
    let compressed = c.compress(&input).unwrap();
    let decompressed = c.decompress(&compressed).unwrap();
    assert_eq!(decompressed, input);
}

/// 变异：混合长短重复
#[test]
fn mutation_mixed_repeats() {
    let c = RleCompressor::new();
    let mut input = Vec::new();
    input.extend(vec![0x01; 10]); // 短重复
    input.extend(vec![0x02; 200]); // 长重复
    input.extend(vec![0x03; 5]); // 短重复
    input.extend(vec![0x04; 300]); // 跨越 255 边界

    let compressed = c.compress(&input).unwrap();
    let decompressed = c.decompress(&compressed).unwrap();
    assert_eq!(decompressed, input);
}

/// 变异：压缩后再压缩（嵌套压缩）
#[test]
fn mutation_double_compress() {
    let c = RleCompressor::new();
    let input = vec![0x42u8; 100];

    let compressed_once = c.compress(&input).unwrap();
    let compressed_twice = c.compress(&compressed_once).unwrap();

    // 解压两次
    let decompressed_once = c.decompress(&compressed_twice).unwrap();
    let decompressed_twice = c.decompress(&decompressed_once).unwrap();

    assert_eq!(decompressed_twice, input);
}
