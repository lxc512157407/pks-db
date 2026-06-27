//! crypto/ec_helpers.rs 覆盖率驱动测试
//!
//! 测试 hex_to_bytes：hex 字符串 → 字节数组转换，
//! 含奇数长度前补零对齐和非法 hex 字符静默过滤。

use pks_db::crypto::ec_helpers::hex_to_bytes;

/// 空字符串返回空 Vec
#[test]
fn hex_to_bytes_empty_string_yields_empty_vec() {
    // Arrange
    let hex = "";

    // Act
    let bytes = hex_to_bytes(hex);

    // Assert
    assert!(
        bytes.is_empty(),
        "空字符串应返回空 Vec，实际长度 {}",
        bytes.len()
    );
}

/// 标准偶数长度 hex 字符串
#[test]
fn hex_to_bytes_even_length_parses_correctly() {
    // Arrange
    let hex = "deadbeef";

    // Act
    let bytes = hex_to_bytes(hex);

    // Assert
    assert_eq!(
        bytes,
        vec![0xde, 0xad, 0xbe, 0xef],
        "deadbeef 应解析为 [0xde, 0xad, 0xbe, 0xef]"
    );
}

/// 奇数长度 hex：前补零 "0" 再按字节解析
#[test]
fn hex_to_bytes_odd_length_pads_leading_zero() {
    // Arrange — "abc" 有 3 个 nibble，补零为 "0abc"
    let hex = "abc";

    // Act
    let bytes = hex_to_bytes(hex);

    // Assert
    assert_eq!(
        bytes,
        vec![0x0a, 0xbc],
        "\"abc\" 补零为 \"0abc\" 后应解析为 [0x0a, 0xbc]"
    );
}

/// 单个 nibble（奇数）：pad → "0f" → [0x0f]
#[test]
fn hex_to_bytes_single_nibble_pads_and_parses() {
    // Arrange
    let hex = "f";

    // Act
    let bytes = hex_to_bytes(hex);

    // Assert
    assert_eq!(bytes, vec![0x0f], "\"f\" 补零为 \"0f\" 后应解析为 [0x0f]");
}

/// 单个字节（偶数）："ff" → [0xff]
#[test]
fn hex_to_bytes_single_byte_parses_correctly() {
    // Arrange
    let hex = "ff";

    // Act
    let bytes = hex_to_bytes(hex);

    // Assert
    assert_eq!(bytes, vec![0xff], "\"ff\" 应解析为 [0xff]");
}

/// 全零 hex
#[test]
fn hex_to_bytes_all_zeros_parses_correctly() {
    // Arrange
    let hex = "0000";

    // Act
    let bytes = hex_to_bytes(hex);

    // Assert
    assert_eq!(bytes, vec![0x00, 0x00], "\"0000\" 应解析为 [0x00, 0x00]");
}

/// 非法 hex 字符被静默过滤（filter_map 按 2 字符对整体跳过）
#[test]
fn hex_to_bytes_invalid_chars_are_silently_skipped() {
    // Arrange — "abXY" 中 "ab" 合法、"XY" 非法，filter_map 按对整体跳过
    let hex = "abXY";

    // Act
    let bytes = hex_to_bytes(hex);

    // Assert — 仅合法对 "ab" 被保留
    assert_eq!(
        bytes,
        vec![0xab],
        "\"abXY\" 中 XY 非法，仅 \"ab\" 应被解析为 [0xab]"
    );
}

/// 全部非法字符返回空 Vec
#[test]
fn hex_to_bytes_all_invalid_yields_empty_vec() {
    // Arrange
    let hex = "xyz";

    // Act
    let bytes = hex_to_bytes(hex);

    // Assert
    assert!(
        bytes.is_empty(),
        "全非法字符应返回空 Vec，实际长度 {}",
        bytes.len()
    );
}

/// 含空格等非 hex 字符
#[test]
fn hex_to_bytes_non_hex_characters_filtered() {
    // Arrange — "a b" 中空格非法
    let hex = "a b";

    // Act
    let bytes = hex_to_bytes(hex);

    // Assert — " b" 非法（空格不是 hex），只有 "a"（奇数）→ "0a"
    assert_eq!(
        bytes,
        vec![0x0a],
        "\"a b\" 应仅解析 \"a\"，补零为 \"0a\" → [0x0a]"
    );
}

/// 大写 hex 字母同样解析
#[test]
fn hex_to_bytes_uppercase_parses_correctly() {
    // Arrange
    let hex = "ABCDEF";

    // Act
    let bytes = hex_to_bytes(hex);

    // Assert
    assert_eq!(
        bytes,
        vec![0xab, 0xcd, 0xef],
        "\"ABCDEF\" 应解析为 [0xab, 0xcd, 0xef]"
    );
}

/// 大长度 hex（验证步长正确）
#[test]
fn hex_to_bytes_large_input_coverage() {
    // Arrange — 32 字节 hex (64 字符)
    let hex = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

    // Act
    let bytes = hex_to_bytes(hex);

    // Assert
    assert_eq!(
        bytes.len(),
        32,
        "64 字符 hex 应解析为 32 字节，实际 {} 字节",
        bytes.len()
    );
    // 验证首尾字节
    assert_eq!(bytes[0], 0xa1, "首字节应为 0xa1");
    assert_eq!(bytes[31], 0x90, "尾字节应为 0x90");
}

/// 混合数字和大写字母
#[test]
fn hex_to_bytes_mixed_case_and_digits() {
    // Arrange
    let hex = "0123456789AbCdEf";

    // Act
    let bytes = hex_to_bytes(hex);

    // Assert
    assert_eq!(
        bytes,
        vec![0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef],
        "混合大小写+数字应正确解析"
    );
}
