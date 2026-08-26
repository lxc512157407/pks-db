//! Decimal 共享工具（存储层 + Arrow 层共用）。
//!
//! 设计约束：
//! - 不依赖 `datafusion` feature（存储层 lib 不能引用 feature 门控模块）。
//! - 零分配热路径（parse_decimal_to_i128 手写逐字节累加）。

/// 将十进制字符串按 scale 解析为 unscaled i128。
///
/// 语义与旧 `arrow_conv.rs` 的 `parse_decimal_to_i128` 完全一致：
/// - 支持可选 `+`/`-` 前缀
/// - 小数点位置由字符串本身决定，scale 参数控制**保留几位小数**
///   （不足补 0，超出截断）
/// - 非数字字符 / 溢出 → `None`
// 逐字符状态机（符号/整数/小数/溢出一体），拆分会破坏与旧 arrow_conv 实现的
// 逐行对齐性（workspace lints 收口评估豁免，2026-08-27）
#[allow(clippy::cognitive_complexity)]
pub fn parse_decimal_to_i128(s: &str, scale: u8) -> Option<i128> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (sign, rest) = if let Some(stripped) = s.strip_prefix('-') {
        (-1i128, stripped)
    } else if let Some(stripped) = s.strip_prefix('+') {
        (1i128, stripped)
    } else {
        (1i128, s)
    };
    let (int_part, frac_part) = match rest.split_once('.') {
        Some((i, f)) => (i, f),
        None => (rest, ""),
    };
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    let mut int_val: i128 = 0;
    for b in int_part.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        int_val = int_val.checked_mul(10)?.checked_add((b - b'0') as i128)?;
    }
    let scale = scale as usize;
    let mut frac_val: i128 = 0;
    for b in frac_part.bytes().take(scale) {
        if !b.is_ascii_digit() {
            return None;
        }
        frac_val = frac_val.checked_mul(10)?.checked_add((b - b'0') as i128)?;
    }
    let frac_len = frac_part.len().min(scale);
    let shift = scale - frac_len;
    Some(
        sign * (int_val.checked_mul(10i128.pow(scale as u32))?
            + frac_val.checked_mul(10i128.pow(shift as u32))?),
    )
}

/// 将 i128 unscaled integer 按 scale 还原为 canonical 十进制字符串。
///
/// `format_decimal_i128(123456, 2)` → `"1234.56"`
/// `format_decimal_i128(123400, 2)` → `"1234.00"`
/// `format_decimal_i128(-1230, 1)` → `"-123.0"`
pub fn format_decimal_i128(raw: i128, scale: u8) -> String {
    let scale = scale.max(0) as u32;
    if scale == 0 {
        return raw.to_string();
    }
    let sign = if raw < 0 { "-" } else { "" };
    let abs = raw.unsigned_abs();
    let divisor = 10u128.pow(scale);
    let int_part = abs / divisor;
    let frac_part = abs % divisor;
    format!("{}{}.{:0width$}", sign, int_part, frac_part, width = scale as usize)
}

/// 对 i128 unscaled value 做 scale 转换（checked 溢出返回 `None`）。
///
/// `rescale_i128(123456, 3, 2)` → `Some(12345)`  （1234.456 → 123.45，截断小数）
/// `rescale_i128(123456, 2, 4)` → `Some(12345600)`（1234.56 → 1234.5600，补零）
pub fn rescale_i128(v: i128, from_scale: u8, to_scale: u8) -> Option<i128> {
    if from_scale == to_scale {
        return Some(v);
    }
    if from_scale < to_scale {
        let pow = 10i128.pow((to_scale - from_scale) as u32);
        v.checked_mul(pow)
    } else {
        let pow = 10i128.pow((from_scale - to_scale) as u32);
        let abs = v.unsigned_abs() / pow as u128;
        let sign = if v < 0 { -1 } else { 1 };
        Some(sign * abs as i128)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_basic() {
        assert_eq!(parse_decimal_to_i128("250.00", 2), Some(25000));
        assert_eq!(parse_decimal_to_i128("250", 2), Some(25000));
        assert_eq!(parse_decimal_to_i128("0.1", 2), Some(10));
        assert_eq!(parse_decimal_to_i128("-123.45", 2), Some(-12345));
    }

    #[test]
    fn parse_truncate_and_pad() {
        assert_eq!(parse_decimal_to_i128("1.234", 2), Some(123)); // 截断
        assert_eq!(parse_decimal_to_i128("1.2", 2), Some(120));   // 补零
        assert_eq!(parse_decimal_to_i128("1.", 2), Some(100));
        assert_eq!(parse_decimal_to_i128(".5", 2), Some(50));
    }

    #[test]
    fn parse_invalid() {
        assert_eq!(parse_decimal_to_i128("", 2), None);
        assert_eq!(parse_decimal_to_i128("abc", 2), None);
        assert_eq!(parse_decimal_to_i128("12.3.4", 2), None);
    }

    #[test]
    fn format_roundtrip() {
        for (raw, scale, expected) in [
            (25000u128, 2, "250.00"),
            (123456u128, 2, "1234.56"),
            (123400u128, 2, "1234.00"),
            (1230u128, 1, "123.0"),
            (5u128, 0, "5"),
            (12345u128, 4, "1.2345"),
            (0u128, 2, "0.00"),
            (100u128, 2, "1.00"),
        ] {
            let s = format_decimal_i128(raw as i128, scale);
            assert_eq!(s, expected, "raw={} scale={}", raw, scale);
            let round = parse_decimal_to_i128(&s, scale).unwrap();
            assert_eq!(round as u128, raw, "roundtrip raw={} scale={}", raw, scale);
        }
    }

    #[test]
    fn format_negative() {
        assert_eq!(format_decimal_i128(-1230, 1), "-123.0");
        assert_eq!(format_decimal_i128(-5, 0), "-5");
    }

    #[test]
    fn rescale() {
        assert_eq!(rescale_i128(123456, 3, 2), Some(12345));
        assert_eq!(rescale_i128(123456, 2, 4), Some(12345600));
        assert_eq!(rescale_i128(123456, 2, 2), Some(123456));
        assert_eq!(rescale_i128(-123456, 3, 2), Some(-12345));
    }
}
