//! SME SM2 DER 编解码工具函数（手工 DER，Plan 15 S15.2）
//!
//! pkcs8.rs 和 spki.rs 共享的底层 DER TLV 构造/解析辅助。

/// SM2 OID: 1.2.156.10197.1.301，DER 编码字节
pub(super) const SM2_OID_DER: &[u8] = &[
    0x06, 0x08, 0x2a, 0x81, 0x1c, 0xcf, 0x55, 0x01, 0x82, 0x2d,
];

// ---------------------------------------------------------------------------
// DER 构造
// ---------------------------------------------------------------------------

/// 构造 DER TLV: tag + length + value
pub(super) fn der_tag_length(tag: u8, value: &[u8]) -> Vec<u8> {
    let len = value.len();
    let mut out = Vec::with_capacity(2 + len);
    out.push(tag);
    encode_der_length(&mut out, len);
    out.extend_from_slice(value);
    out
}

/// 编码 DER 长度（短格式：≤127；长格式：0x80 | nbytes + n bytes big-endian）
pub(super) fn encode_der_length(out: &mut Vec<u8>, len: usize) {
    if len <= 127 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        // 跳过前导零字节
        let start = bytes
            .iter()
            .position(|&b| b != 0)
            .unwrap_or(bytes.len() - 1);
        let significant = &bytes[start..];
        out.push(0x80 | significant.len() as u8);
        out.extend_from_slice(significant);
    }
}

/// 构造 context-specific constructed tag: [number] EXPLICIT
pub(super) fn der_context_constructed(number: u8, content: &[u8]) -> Vec<u8> {
    der_tag_length(0xA0 | number, content)
}

/// 编码 BIT STRING: tag(0x03) + length + unused_bits(0x00) + data
pub(super) fn encode_bit_string(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + 1 + data.len());
    out.push(0x03); // BIT STRING tag
    encode_der_length(&mut out, data.len() + 1);
    out.push(0x00); // unused bits = 0
    out.extend_from_slice(data);
    out
}

// ---------------------------------------------------------------------------
// DER 解析
// ---------------------------------------------------------------------------

/// 提取 SEQUENCE 的内容（跳过 tag + length 头）
pub(super) fn der_sequence_content(der: &[u8]) -> Option<&[u8]> {
    der_field_content_bounded(der, 0, 0x30)
}

/// 从 pos 开始提取指定 tag 的 DER TLV 值内容
pub(super) fn der_field_content(
    der: &[u8],
    pos: usize,
    expected_tag: u8,
) -> Option<&[u8]> {
    der_field_content_bounded(&der[pos..], 0, expected_tag)
}

/// 跳过 pos 位置的一个 DER 字段，返回下一个字段的开始位置
pub(super) fn skip_der_field(data: &[u8], pos: usize) -> Option<usize> {
    if pos >= data.len() {
        return None;
    }
    let (len, len_bytes) = decode_der_length(&data[pos + 1..])?;
    Some(pos + 1 + len_bytes + len)
}

/// 解码 DER 长度，返回 (value_length, bytes_used_for_length)
pub(super) fn decode_der_length(data: &[u8]) -> Option<(usize, usize)> {
    if data.is_empty() {
        return None;
    }
    if data[0] <= 127 {
        Some((data[0] as usize, 1))
    } else {
        let nbytes = (data[0] & 0x7F) as usize;
        if nbytes == 0 || nbytes > 8 || 1 + nbytes > data.len() {
            return None;
        }
        let mut len = 0usize;
        for &b in &data[1..1 + nbytes] {
            len = (len << 8) | b as usize;
        }
        Some((len, 1 + nbytes))
    }
}

// ---------------------------------------------------------------------------
// 内部辅助
// ---------------------------------------------------------------------------

/// 从 slice 开头提取指定 tag 的值内容
fn der_field_content_bounded(
    data: &[u8],
    pos: usize,
    expected_tag: u8,
) -> Option<&[u8]> {
    if data.is_empty() || pos >= data.len() || data[pos] != expected_tag {
        return None;
    }
    let (len, len_bytes) = decode_der_length(&data[pos + 1..])?;
    let content_start = pos + 1 + len_bytes;
    let content_end = content_start + len;
    if content_end > data.len() {
        return None;
    }
    Some(&data[content_start..content_end])
}
