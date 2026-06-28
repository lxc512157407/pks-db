//! sm9/g2_helpers.rs 专项覆盖率测试
//!
//! 覆盖 u256_from_hex / hex_to_bytes / fp2_sqrt 全部分支：
//! - 偶数/奇数长度 hex 解析
//! - 0x 前缀处理
//! - 超长 hex → unwrap_or(ZERO)
//! - 无效 hex 字符 → unwrap_or(0)
//! - 空字符串
//! - fp2_sqrt 占位始终返回 None

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::Fp2;
use pks_db::crypto::sm9::g2_helpers::{fp2_sqrt, hex_to_bytes, u256_from_hex};

// ─── u256_from_hex ───

/// 标准 64 字符 hex 正确解析为非零 U256
#[test]
fn u256_from_hex_parses_valid_64_char_hex() {
    let val = u256_from_hex("93DE051D62BF718FF5ED0704487D01D6E1E4086909DC3280E8C4E4817C66DDDD");
    assert!(!val.is_zero(), "非零 hex 应解析为非零 U256");
    assert!(val.is_odd(), "末位 D 为奇数");
}

/// 带 0x 前缀的 hex 与不带前缀结果一致
#[test]
fn u256_from_hex_strips_0x_prefix() {
    let with_prefix = u256_from_hex("0xFF");
    let without_prefix = u256_from_hex("FF");
    assert_eq!(with_prefix, without_prefix);
}

/// 短 hex 字符串正确解析（高位补零）
#[test]
fn u256_from_hex_parses_short_hex() {
    let val = u256_from_hex("FF");
    assert_eq!(val, U256::new(255, 0, 0, 0));
}

/// 空字符串解析为 ZERO
#[test]
fn u256_from_hex_empty_string_is_zero() {
    let val = u256_from_hex("");
    assert!(val.is_zero());
}

/// 超长 hex（> 32 字节）触发 from_bytes_be Err → unwrap_or(ZERO)
#[test]
fn u256_from_hex_overlong_returns_zero() {
    // 65 个字符 → 33 字节（奇数长度），超出 U256 范围
    let val = u256_from_hex("1000000000000000000000000000000000000000000000000000000000000000FF");
    assert!(val.is_zero(), "超长 hex 应通过 unwrap_or 返回 ZERO");
}

/// 66 个字符（偶数长度，33 字节）同样超出 → ZERO
#[test]
fn u256_from_hex_overlong_even_length_returns_zero() {
    let val = u256_from_hex("010000000000000000000000000000000000000000000000000000000000000000FF");
    assert!(val.is_zero());
}

// ─── hex_to_bytes ───

/// 偶数长度 hex 正确转字节
#[test]
fn hex_to_bytes_even_length() {
    let bytes = hex_to_bytes("48656C6C6F");
    assert_eq!(bytes, vec![0x48, 0x65, 0x6C, 0x6C, 0x6F]);
}

/// 奇数长度 hex：首字符单独解析，其余按对解析
#[test]
fn hex_to_bytes_odd_length() {
    let bytes = hex_to_bytes("FFF");
    assert_eq!(bytes, vec![0x0F, 0xFF]);
}

/// 0x 前缀被正确剥离
#[test]
fn hex_to_bytes_strips_0x_prefix() {
    assert_eq!(hex_to_bytes("0xABCD"), vec![0xAB, 0xCD]);
    assert_eq!(hex_to_bytes("0xABCD"), hex_to_bytes("ABCD"));
}

/// 空字符串返回空 Vec
#[test]
fn hex_to_bytes_empty_returns_empty_vec() {
    assert!(hex_to_bytes("").is_empty());
}

/// 无效 hex 字符通过 unwrap_or(0) 静默替换为零
#[test]
fn hex_to_bytes_invalid_chars_become_zero() {
    let bytes = hex_to_bytes("GG");
    assert_eq!(bytes, vec![0u8]);
}

// ─── fp2_sqrt ───

/// fp2_sqrt 占位实现始终返回 None（A-57: hash-to-G2 未实现）
#[test]
fn fp2_sqrt_always_returns_none() {
    let curve = Sm9Curve::params();
    let v = Fp2::zero(curve.p);
    assert!(fp2_sqrt(&v, &curve).is_none());
}
