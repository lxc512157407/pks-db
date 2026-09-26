use super::*;
/// String → SmallStr（≤22B）或 String，复用现有 SmallStr 优化
#[inline]
pub(crate) fn str_to_compact(s: &str) -> CompactValue {
    if let Some(ss) = SmallStr::new(s) {
        CompactValue::SmallStr(ss)
    } else {
        CompactValue::String(s.to_string())
    }
}

/// Q6: 查表 hex 编码（替代逐字节 format!("{:02x}")）
#[inline]
pub(crate) fn hex_encode(b: &[u8]) -> String {
    const HEX_CHARS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for byte in b {
        s.push(HEX_CHARS[(byte >> 4) as usize] as char);
        s.push(HEX_CHARS[(byte & 0xf) as usize] as char);
    }
    s
}

// ========================================================================
// PaxBlock — 一个 PAX 块（1024 行，列式存储）
// ========================================================================

