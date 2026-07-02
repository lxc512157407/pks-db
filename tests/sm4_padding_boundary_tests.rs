//! BugHunt-18: crypto/sm4/padding.rs 边界/异常测试
//!
//! 目标：验证 PKCS7 填充/去填充在边界输入下的行为。
//! 发现的 bug：
//!   BUG-18-2: block_size=0 时 data.len() % block_size 触发除零 panic
//!   BUG-18-3: block_size > 255 时 pad_len as u8 静默截断（填充字节值错误）
//! 遵循铁律 17：AAA 三段式 + 精确断言。

use pks_db::crypto::sm4::{pkcs7_pad, pkcs7_unpad};
use rstest::rstest;

// ═══════════════════════════════════════════════════════════════
// 基本功能：PKCS7 填充正确性
// ═══════════════════════════════════════════════════════════════

#[test]
fn pkcs7_pad_empty_data_adds_full_block() {
    let result = pkcs7_pad(&[], 16);
    // 空数据 → pad_len = 16 - (0 % 16) = 16 → 整块填充
    assert_eq!(result.len(), 16, "空数据应填充到 1 个块");
    assert!(
        result.iter().all(|&b| b == 16),
        "填充字节应全为 16"
    );
}

#[test]
fn pkcs7_pad_data_smaller_than_block() {
    let result = pkcs7_pad(&[0xAA; 10], 16);
    // 10 字节 → pad_len = 16 - 10 = 6
    assert_eq!(result.len(), 16, "应填充到块边界");
    assert_eq!(&result[..10], &[0xAA; 10], "原始数据应保留");
    assert!(
        result[10..].iter().all(|&b| b == 6),
        "填充字节应全为 6"
    );
}

#[test]
fn pkcs7_pad_exact_block_adds_full_padding_block() {
    // 数据恰好是块大小整数倍时，PKCS7 规定追加一个完整填充块
    let result = pkcs7_pad(&[0x01; 16], 16);
    assert_eq!(result.len(), 32, "满块数据应追加一个完整填充块");
    assert_eq!(&result[..16], &[0x01; 16]);
    assert!(
        result[16..].iter().all(|&b| b == 16),
        "追加块填充字节应全为 16"
    );
}

#[test]
fn pkcs7_pad_15_bytes_adds_one_byte() {
    let result = pkcs7_pad(&[0x42; 15], 16);
    assert_eq!(result.len(), 16, "15 字节应追加 1 字节");
    assert_eq!(result[15], 1, "追加字节应为 1");
}

// ═══════════════════════════════════════════════════════════════
// 参数化：各种数据长度
// ═══════════════════════════════════════════════════════════════

#[rstest]
#[case(0)]
#[case(1)]
#[case(8)]
#[case(15)]
#[case(16)]
#[case(17)]
#[case(31)]
#[case(32)]
#[case(64)]
fn pkcs7_pad_unpad_roundtrip(#[case] data_len: usize) {
    let original: Vec<u8> = (0..data_len).map(|i| (i % 251) as u8).collect();
    let padded = pkcs7_pad(&original, 16);

    // 填充后长度必须是块大小整数倍
    assert_eq!(
        padded.len() % 16,
        0,
        "填充后长度必须是 block_size 的整数倍"
    );
    // 且至少追加 1 字节
    assert!(padded.len() > data_len, "PKCS7 必须追加至少 1 字节填充");

    // 去填充应恢复原始数据
    let mut padded_mut = padded.clone();
    let recovered = pkcs7_unpad(&mut padded_mut).expect("合法填充应成功去填充");
    assert_eq!(recovered, original, "去填充应恢复原始数据");
}

// ═══════════════════════════════════════════════════════════════
// 去填充：非法输入拒绝
// ═══════════════════════════════════════════════════════════════

#[test]
fn pkcs7_unpad_empty_returns_none() {
    let mut empty: Vec<u8> = vec![];
    assert!(pkcs7_unpad(&mut empty).is_none(), "空输入应返回 None");
}

#[test]
fn pkcs7_unpad_pad_len_zero_returns_none() {
    // 最后一字节为 0 → 非法填充
    let mut data = vec![0x00u8; 16];
    data[15] = 0;
    assert!(
        pkcs7_unpad(&mut data).is_none(),
        "pad_len=0 应被拒绝（PKCS7 填充值范围 1..=block_size）"
    );
}

#[test]
fn pkcs7_unpad_pad_len_exceeds_data_returns_none() {
    // 数据仅 3 字节，但最后一字节声称 pad_len=5
    let mut data = vec![0x05, 0x05, 0x05];
    assert!(
        pkcs7_unpad(&mut data).is_none(),
        "pad_len > data.len() 应返回 None"
    );
}

#[test]
fn pkcs7_unpad_inconsistent_pad_bytes_returns_none() {
    // 声称 pad_len=4，但只有最后 3 字节是 4
    let mut data = vec![0u8; 12];
    data[8] = 0x03; // 不一致
    data[9] = 0x04;
    data[10] = 0x04;
    data[11] = 0x04;
    assert!(
        pkcs7_unpad(&mut data).is_none(),
        "填充字节不一致应返回 None"
    );
}

#[test]
fn pkcs7_unpad_consistent_pad_bytes_succeeds() {
    let mut data = vec![0xAA; 12];
    data.extend_from_slice(&[4u8; 4]); // pad_len=4，4 字节全为 4
    let result = pkcs7_unpad(&mut data).expect("一致填充应成功");
    assert_eq!(result, vec![0xAA; 12]);
}

#[test]
fn pkcs7_unpad_single_byte_pad_len_one() {
    let mut data = vec![0x77, 0x01];
    let result = pkcs7_unpad(&mut data).expect("单字节填充应成功");
    assert_eq!(result, vec![0x77]);
}

#[test]
fn pkcs7_unpad_all_pad_bytes() {
    // 整个数据都是填充（pad_len = len）
    let mut data = vec![3u8; 3];
    let result = pkcs7_unpad(&mut data).expect("全填充数据应成功去填充为空");
    assert!(result.is_empty(), "去填充后应为空");
}

// ═══════════════════════════════════════════════════════════════
// 🐛 BUG-18-2: block_size=0 触发除零 panic
// ═══════════════════════════════════════════════════════════════

/// 此测试验证 block_size=0 时的行为。
/// 修复前：`data.len() % block_size` 触发裸除零 panic（消息晦涩）。
/// 修复后（BUG-18-2）：明确断言 block_size 在 1..=255，panic 含清晰消息。
#[test]
#[should_panic(expected = "PKCS7 block_size 必须在 1..=255")]
fn pkcs7_pad_block_size_zero_panics_with_clear_message() {
    let _ = pkcs7_pad(&[0x01, 0x02], 0);
}

// ═══════════════════════════════════════════════════════════════
// 🐛 BUG-18-3 修复验证: block_size > 255 现在明确报错而非静默截断
// ═══════════════════════════════════════════════════════════════

/// 修复前：block_size=256 时 pad_len=256 as u8 截断为 0，填充字节全为 0（非法），
/// 数据不可恢复。修复后（BUG-18-3）：明确断言拒绝。
#[test]
#[should_panic(expected = "PKCS7 block_size 必须在 1..=255")]
fn pkcs7_pad_block_size_256_rejected() {
    let _ = pkcs7_pad(&[], 256);
}

/// block_size=257 同样应被拒绝
#[test]
#[should_panic(expected = "PKCS7 block_size 必须在 1..=255")]
fn pkcs7_pad_block_size_257_rejected() {
    let _ = pkcs7_pad(&[0xAB], 257);
}

// ═══════════════════════════════════════════════════════════════
// 去填充：边界值 pad_len = block_size（合法最大填充）
// ═══════════════════════════════════════════════════════════════

#[test]
fn pkcs7_unpad_max_pad_len_equal_data_len() {
    // pad_len == data.len() → 去填充后为空（合法）
    let mut data = vec![2u8; 2];
    let result = pkcs7_unpad(&mut data).expect("pad_len==len 应成功");
    assert!(result.is_empty());
}

#[test]
fn pkcs7_unpad_pad_len_one_greater_than_data_returns_none() {
    // pad_len = data.len() + 1 → 越界
    let mut data = vec![3u8; 2];
    assert!(pkcs7_unpad(&mut data).is_none());
}
