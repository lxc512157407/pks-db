//! SME SM2 DER 编解码工具函数（手工 DER，Plan 15 S15.2）
//!
//! pkcs8.rs 和 spki.rs 共享的底层 DER TLV 构造/解析辅助。

/// SM2 OID: 1.2.156.10197.1.301，DER 编码字节
pub(super) const SM2_OID_DER: &[u8] = &[0x06, 0x08, 0x2a, 0x81, 0x1c, 0xcf, 0x55, 0x01, 0x82, 0x2d];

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
pub(super) fn der_field_content(der: &[u8], pos: usize, expected_tag: u8) -> Option<&[u8]> {
    // BUG 修复：pos > der.len() 时 &der[pos..] 会 panic（切片越界）。
    // skip_der_field 对声明长度超过实际数据的恶意 DER 会返回越界 pos，
    // 调用者（如 decode_private_key_info）将其传入此处，触发 panic = DoS 漏洞。
    // pos == der.len() 时 &der[pos..] 是合法空切片，交给 bounded 处理。
    if pos > der.len() {
        return None;
    }
    der_field_content_bounded(&der[pos..], 0, expected_tag)
}

/// 解析 AlgorithmIdentifier（SEQUENCE { OID, params }），返回 (next_pos, oid_full_tlv_bytes)。
///
/// 🟠-1 修复（09-crypto 审计）：原 `skip_der_field` 直接跳过 AlgorithmIdentifier，
/// 从不比较 OID —— 导致 RSA/EC-P256/Ed25519 的 PKCS#8/SPKI PEM 被当作 SM2 密钥接受
/// （跨算法密钥混淆/算法替换）。本 helper 返回完整的 OID TLV 字节（含 tag+length+value），
/// 供调用方与 `SM2_OID_DER` 严格比较。
///
/// 🔴-3 修复（09-crypto 审计）：除验证 OID 外，还严格校验 AlgorithmIdentifier 的
/// **第二字段（parameters）**。SM2 PKCS#8/SPKI 编码侧（`wrap_private_key_info`/
/// `encode_spki`）写入的是 `SEQUENCE { OID, NULL }`——parameters 必须是 NULL（0x05 0x00）
/// 或缺省（OPTIONAL）。攻击者可构造 OID 正确但 parameters 指向其他曲线（如 EC NamedCurve
/// OID 1.2.840.10045.3.1.7 = P-256）的 PKCS#8，私钥 32 字节被当作 SM2 标量解析而通过校验，
/// 造成静默的跨曲线混淆。本修复在 OID 比较之前拦截：parameters 非 NULL 则拒绝解析。
///
/// 返回的 `oid_tlv` 是 AlgorithmIdentifier 内**第一个**字段（OID）的完整 TLV 字节切片，
/// 长度恰为 SM2_OID_DER.len()（10 字节：1 tag + 1 length + 8 OID content）。
pub(super) fn parse_algorithm_identifier(data: &[u8], pos: usize) -> Option<(usize, &[u8])> {
    if pos >= data.len() {
        return None;
    }
    // AlgorithmIdentifier 应是 SEQUENCE (tag 0x30)
    let algo_inner = der_field_content_bounded(data, pos, 0x30)?;
    // 🔴 修复（2026-09-17 覆盖测试实测发现）：der_length_bytes 返回值已含 tag 字节
    // （1 + length_bytes），此处再 +1 导致 algo_end 多偏移 1 字节——
    // 后续 privateKey OCTET STRING 定位必失败，PKCS#8 导入对所有合法导出均断。
    // 原式 `pos + 1 + der_length_bytes(..) + len` 重复计 tag，改为直接累加。
    let algo_end = pos + der_length_bytes(data, pos) + algo_inner.len();

    // 第一个字段是 OID (tag 0x06)
    let oid_tlv = first_tlv(algo_inner, 0x06)?;

    // 🔴-3 修复：验证 parameters 字段。
    // AlgorithmIdentifier ::= SEQUENCE { algorithm OID, parameters ANY OPTIONAL }
    // OID 之后的剩余字节（after_oid）必须是：
    //   - 空（parameters 缺省，OPTIONAL），或
    //   - 恰好 [0x05, 0x00]（NULL，与编码侧 wrap_private_key_info/encode_spki 一致）。
    // 任何其他值（NamedCurve OID、EC Parameters SEQUENCE、截断数据、多余字段）→ None 拒绝。
    // 这防止「OID 正确 + parameters 指向 P-256/secp256k1」的跨曲线混淆攻击。
    let after_oid = &algo_inner[oid_tlv.len()..];
    if !after_oid.is_empty() && after_oid != &[0x05, 0x00] {
        return None;
    }

    Some((algo_end, oid_tlv))
}

/// 计算 data[pos..] 的 DER 长度字段占用的字节数（含 1 字节 tag 已在 pos）。
fn der_length_bytes(data: &[u8], pos: usize) -> usize {
    if pos + 1 >= data.len() {
        return 1;
    }
    match decode_der_length(&data[pos + 1..]) {
        Some((_, n)) => 1 + n,
        None => 1,
    }
}

/// 返回 data 中第一个 tag == expected_tag 的 TLV 的**完整**字节切片（tag+length+value）。
fn first_tlv(data: &[u8], expected_tag: u8) -> Option<&[u8]> {
    if data.is_empty() || data[0] != expected_tag {
        return None;
    }
    let (len, len_bytes) = decode_der_length(&data[1..])?;
    let end = 1 + len_bytes + len;
    if end > data.len() {
        return None;
    }
    Some(&data[..end])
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
fn der_field_content_bounded(data: &[u8], pos: usize, expected_tag: u8) -> Option<&[u8]> {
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

// ============================================================================
// 铁律 29 阶段 1-2 测试：DER 编解码函数覆盖率测试
// ============================================================================

#[cfg(test)]
mod der_util_tests {
    use super::*;

    // ==================== encode_der_length 边界值测试 ====================

    #[test]
    fn encode_der_length_short_form_single_byte() {
        let mut out = Vec::new();
        encode_der_length(&mut out, 0);
        assert_eq!(out, vec![0x00], "长度0应编码为单字节");
    }

    #[test]
    fn encode_der_length_short_form_max() {
        let mut out = Vec::new();
        encode_der_length(&mut out, 127);
        assert_eq!(out, vec![0x7F], "长度127应编码为单字节");
    }

    #[test]
    fn encode_der_length_long_form_two_bytes() {
        let mut out = Vec::new();
        encode_der_length(&mut out, 128);
        assert_eq!(out, vec![0x81, 0x80], "长度128应编码为长格式");
    }

    #[test]
    fn encode_der_length_long_form_256() {
        let mut out = Vec::new();
        encode_der_length(&mut out, 256);
        assert_eq!(out, vec![0x82, 0x01, 0x00], "长度256应编码为2字节长格式");
    }

    #[test]
    fn encode_der_length_long_form_65536() {
        let mut out = Vec::new();
        encode_der_length(&mut out, 65536);
        assert_eq!(
            out,
            vec![0x83, 0x01, 0x00, 0x00],
            "长度65536应编码为3字节长格式"
        );
    }

    // ==================== decode_der_length 边界值测试 ====================

    #[test]
    fn decode_der_length_short_form() {
        let data = [0x7F];
        let result = decode_der_length(&data);
        assert_eq!(result, Some((127, 1)));
    }

    #[test]
    fn decode_der_length_long_form_two_bytes() {
        let data = [0x81, 0x80];
        let result = decode_der_length(&data);
        assert_eq!(result, Some((128, 2)));
    }

    #[test]
    fn decode_der_length_empty_data_returns_none() {
        let data = [];
        let result = decode_der_length(&data);
        assert_eq!(result, None);
    }

    #[test]
    fn decode_der_length_invalid_long_form_zero_bytes() {
        let data = [0x80]; // 长格式但 0 字节
        let result = decode_der_length(&data);
        assert_eq!(result, None);
    }

    #[test]
    fn decode_der_length_invalid_long_form_too_many_bytes() {
        let data = [0x89, 0x01]; // 9 字节但数据不足
        let result = decode_der_length(&data);
        assert_eq!(result, None);
    }

    // ==================== der_tag_length 测试 ====================

    #[test]
    fn der_tag_length_basic() {
        let value = [0x01, 0x02, 0x03];
        let result = der_tag_length(0x30, &value);
        assert_eq!(result, vec![0x30, 0x03, 0x01, 0x02, 0x03]);
    }

    #[test]
    fn der_tag_length_empty_value() {
        let value = [];
        let result = der_tag_length(0x04, &value);
        assert_eq!(result, vec![0x04, 0x00]);
    }

    // ==================== encode_bit_string 测试 ====================

    #[test]
    fn encode_bit_string_basic() {
        let data = [0xAB, 0xCD];
        let result = encode_bit_string(&data);
        assert_eq!(result, vec![0x03, 0x03, 0x00, 0xAB, 0xCD]);
    }

    #[test]
    fn encode_bit_string_empty() {
        let data = [];
        let result = encode_bit_string(&data);
        assert_eq!(result, vec![0x03, 0x01, 0x00]);
    }

    // ==================== der_sequence_content 测试 ====================

    #[test]
    fn der_sequence_content_valid() {
        // SEQUENCE { 0x01, 0x02 }
        let data = [0x30, 0x02, 0x01, 0x02];
        let result = der_sequence_content(&data);
        assert_eq!(result, Some([0x01, 0x02].as_slice()));
    }

    #[test]
    fn der_sequence_content_empty() {
        // SEQUENCE {}
        let data = [0x30, 0x00];
        let result = der_sequence_content(&data);
        assert_eq!(result, Some([].as_slice()));
    }

    #[test]
    fn der_sequence_content_wrong_tag() {
        let data = [0x31, 0x02, 0x01, 0x02]; // SET 而非 SEQUENCE
        let result = der_sequence_content(&data);
        assert_eq!(result, None);
    }

    #[test]
    fn der_sequence_content_empty_data() {
        let data = [];
        let result = der_sequence_content(&data);
        assert_eq!(result, None);
    }

    // ==================== roundtrip 测试 ====================

    #[test]
    fn der_length_encode_decode_roundtrip() {
        for len in [0, 1, 127, 128, 256, 1000, 65536] {
            let mut encoded = Vec::new();
            encode_der_length(&mut encoded, len);
            let decoded = decode_der_length(&encoded);
            assert_eq!(
                decoded,
                Some((len, encoded.len())),
                "长度 {} roundtrip 失败",
                len
            );
        }
    }

    // ==================== 不变量测试（铁律29阶段2）====================

    #[test]
    fn der_length_encode_never_panics() {
        let mut out = Vec::new();
        for len in [0, 1, 127, 128, 255, 256, 65535, 65536] {
            encode_der_length(&mut out, len);
            out.clear();
        }
    }

    #[test]
    fn der_tag_length_output_starts_with_tag() {
        let tags = [0x02, 0x03, 0x04, 0x30, 0x31, 0xA0, 0xA1];
        let value = [0x01, 0x02, 0x03];
        for tag in tags {
            let result = der_tag_length(tag, &value);
            assert_eq!(result[0], tag, "输出应以 tag 开头");
        }
    }

    #[test]
    fn encode_decode_consistency() {
        let test_lengths = [0, 1, 50, 127, 128, 200, 255, 256, 1000];
        for len in test_lengths {
            let mut encoded = Vec::new();
            encode_der_length(&mut encoded, len);
            let (decoded_len, _) = decode_der_length(&encoded).unwrap();
            assert_eq!(decoded_len, len, "编码解码不一致: {}", len);
        }
    }

    // ==================== 深度bug猎杀 ====================

    /// bug猎杀：encode_der_length 对 usize::MAX 的处理
    /// usize 在 64 位系统上是 8 字节，长格式最多 8 字节
    /// 如果 usize::MAX 编码后解码回来不同，这是 bug
    #[test]
    fn der_length_encode_decode_usize_max() {
        let mut encoded = Vec::new();
        encode_der_length(&mut encoded, usize::MAX);
        let decoded = decode_der_length(&encoded);
        // usize::MAX = 2^64-1 = 18446744073709551615
        // 需要 8 字节表示，长格式头 0x88
        assert!(decoded.is_some(), "usize::MAX 应可编码");
        let (len, bytes_used) = decoded.unwrap();
        assert_eq!(len, usize::MAX, "usize::MAX roundtrip 失败");
        assert_eq!(bytes_used, 9, "usize::MAX 应使用 9 字节（1头+8数据）");
    }

    /// bug猎杀：长格式编码的前导零跳过逻辑
    /// 256 = 0x00000100，应跳过前导零，编码为 [0x82, 0x01, 0x00]
    /// 如果不跳过前导零，会编码为 [0x84, 0x00, 0x00, 0x01, 0x00]
    #[test]
    fn der_length_encode_leading_zero_skip() {
        let mut encoded = Vec::new();
        encode_der_length(&mut encoded, 256);
        // 256 = 0x00000100，有效字节是 [0x01, 0x00]
        assert_eq!(
            encoded,
            vec![0x82, 0x01, 0x00],
            "256 应编码为 0x82 0x01 0x00（跳过前导零）"
        );
    }

    /// bug猎杀：如果 position 找不到非零字节（全零），unwrap_or 的回退
    /// 在 to_be_bytes 中，全零不可能（usize::MAX 至少有一个非零字节）
    /// 但理论上如果 len=0，bytes=[0,0,0,0,0,0,0,0]，position 返回 None
    #[test]
    fn der_length_encode_zero_handled_by_short_form() {
        // len=0 走短格式分支，不会进入长格式的 position 逻辑
        let mut encoded = Vec::new();
        encode_der_length(&mut encoded, 0);
        assert_eq!(encoded, vec![0x00]);
    }

    /// bug猎杀：decode_der_length 对数据截断的处理
    /// 长格式头说有 N 字节数据，但实际数据不足
    #[test]
    fn der_length_decode_truncated_long_form() {
        // 0x83 表示 3 字节数据，但只提供 2 字节
        let data = [0x83, 0x01, 0x00]; // 缺少第3字节
        let result = decode_der_length(&data);
        assert_eq!(result, None, "截断的长格式应返回 None");
    }

    /// bug猎杀：decode_der_length 对 nbytes=0 的处理（0x80）
    /// DER 规范禁止 0 字节长格式
    #[test]
    fn der_length_decode_zero_nbytes_rejected() {
        let data = [0x80];
        let result = decode_der_length(&data);
        assert_eq!(result, None, "0字节长格式应被拒绝");
    }

    /// bug猎杀：decode_der_length 对 nbytes>8 的处理
    /// DER 规范最多 8 字节（usize 限制）
    #[test]
    fn der_length_decode_excessive_nbytes_rejected() {
        // 0x89 = 0x80 | 9，表示 9 字节数据（超过 8 字节限制）
        let data = [0x89, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09];
        let result = decode_der_length(&data);
        assert_eq!(result, None, "超过8字节的长格式应被拒绝");
    }

    /// bug猎杀：skip_der_field 对越界的处理
    #[test]
    fn skip_der_field_out_of_bounds() {
        let data = [0x30, 0x02, 0x01, 0x02];
        // pos 超过数据长度
        let result = skip_der_field(&data, 10);
        assert_eq!(result, None, "越界 pos 应返回 None");
    }

    /// bug猎杀：skip_der_field 对不完整数据的处理
    #[test]
    fn skip_der_field_incomplete_data() {
        // tag=0x30，但长度字节说有 10 字节，实际只有 2 字节
        let data = [0x30, 0x0A, 0x01, 0x02];
        let result = skip_der_field(&data, 0);
        // decode_der_length 成功（长度=10），但实际数据不足
        // skip_der_field 返回 Some(pos + 1 + len_bytes + len)
        // = Some(0 + 1 + 1 + 10) = Some(12)
        // 但 data.len() = 4，所以返回的 pos 越界
        // 这可能是一个 bug：skip_der_field 不验证结果是否越界
        if let Some(next_pos) = result {
            assert!(
                next_pos > data.len(),
                "skip_der_field 对不完整数据应返回越界位置（调用者需检查）"
            );
        }
    }

    /// bug猎杀：der_field_content 对长度为 0 的值的处理
    #[test]
    fn der_field_content_zero_length_value() {
        // SEQUENCE { } — 长度为 0
        let data = [0x30, 0x00];
        let content = der_sequence_content(&data);
        assert_eq!(content, Some([].as_slice()), "空 SEQUENCE 应返回空切片");
    }

    /// bug猎杀：der_field_content 对值数据被截断的处理
    #[test]
    fn der_field_content_truncated_value() {
        // SEQUENCE 长度说有 5 字节，但只有 2 字节
        let data = [0x30, 0x05, 0x01, 0x02];
        let content = der_sequence_content(&data);
        assert_eq!(content, None, "截断的 SEQUENCE 应返回 None");
    }

    /// bug猎杀：encode_bit_string 的长度计算
    /// unused_bits 字节计入长度，所以实际长度 = data.len() + 1
    #[test]
    fn encode_bit_string_length_includes_unused_bits_byte() {
        let data = [0xAB; 100];
        let result = encode_bit_string(&data);
        // tag(1) + length编码 + unused_bits(1) + data(100)
        // length = 101 = 0x65
        assert_eq!(result[0], 0x03); // BIT STRING tag
        assert_eq!(result[1], 101); // length = 100 + 1
        assert_eq!(result[2], 0x00); // unused bits
        assert_eq!(result.len(), 103); // 1 + 1 + 1 + 100
    }

    /// bug猎杀：encode_bit_string 对大长度的编码
    #[test]
    fn encode_bit_string_large_data() {
        let data = vec![0xAB; 300];
        let result = encode_bit_string(&data);
        // length = 301 = 0x012D
        // 长格式：0x82, 0x01, 0x2D
        assert_eq!(result[0], 0x03);
        assert_eq!(result[1], 0x82); // 长格式，2字节
        assert_eq!(result[2], 0x01);
        assert_eq!(result[3], 0x2D);
        assert_eq!(result[4], 0x00); // unused bits
    }

    /// bug猎杀：der_context_constructed 的 tag 计算
    /// 0xA0 | number，如果 number > 0x0F，高位会被截断
    #[test]
    fn der_context_constructed_tag_range() {
        for number in 0..=15 {
            let result = der_context_constructed(number, &[0x01]);
            assert_eq!(result[0], 0xA0 | number, "tag 应为 0xA0 | {}", number);
        }
    }

    /// bug猎杀：der_tag_length 对非常大值的编码
    #[test]
    fn der_tag_length_large_value() {
        let value = vec![0xAB; 1000];
        let result = der_tag_length(0x30, &value);
        assert_eq!(result[0], 0x30);
        // 1000 = 0x03E8，长格式 0x82, 0x03, 0xE8
        assert_eq!(result[1], 0x82);
        assert_eq!(result[2], 0x03);
        assert_eq!(result[3], 0xE8);
        assert_eq!(result.len(), 4 + 1000);
    }

    /// bug猎杀：decode_der_length 对单字节 0x80 的处理
    /// 0x80 在 DER 中是"不定长度"标记，我们的实现应拒绝
    #[test]
    fn der_length_decode_indefinite_length_rejected() {
        let data = [0x80];
        let result = decode_der_length(&data);
        assert_eq!(result, None, "不定长度标记应被拒绝");
    }

    /// bug猎杀：der_field_content 对 pos 在数据中间的处理
    #[test]
    fn der_field_content_at_offset() {
        // [padding] SEQUENCE { 0x01 }
        let data = [0xFF, 0xFF, 0x30, 0x01, 0x01];
        let content = der_field_content(&data, 2, 0x30);
        assert_eq!(content, Some([0x01].as_slice()));
    }

    /// bug猎杀：der_field_content 对错误 tag 的处理
    #[test]
    fn der_field_content_wrong_tag_at_pos() {
        let data = [0x30, 0x01, 0x01];
        let content = der_field_content(&data, 0, 0x04); // 期望 OCTET STRING，实际 SEQUENCE
        assert_eq!(content, None);
    }

    /// bug猎杀：SM2_OID_DER 的正确性
    /// OID 1.2.156.10197.1.301 的 DER 编码
    #[test]
    fn sm2_oid_der_correctness() {
        // OID tag = 0x06
        assert_eq!(SM2_OID_DER[0], 0x06);
        // 长度 = 8
        assert_eq!(SM2_OID_DER[1], 0x08);
        // OID 内容：1.2.156.10197.1.301
        // 编码规则：前两个节点合并为 40*1+2=42=0x2A
        assert_eq!(SM2_OID_DER[2], 0x2A);
        // 156 = 0x9C，但 DER 多字节编码：0x81 0x1C
        assert_eq!(SM2_OID_DER[3], 0x81);
        assert_eq!(SM2_OID_DER[4], 0x1C);
    }

    // ==================== 变异攻击：panic / DoS bug ====================

    /// 🔴 BUG：skip_der_field 对声明长度超过实际数据的 DER 返回越界 pos
    /// 恶意构造的 PKCS#8 PEM 可触发：length 字段声明 4096 字节，但实际只有几字节
    #[test]
    fn bug_skip_der_field_returns_out_of_bounds_pos() {
        // SEQUENCE, length=4096 (0x83 0x00 0x10 0x00), 但无实际数据
        let malicious = [0x30u8, 0x83, 0x00, 0x10, 0x00];
        let pos = skip_der_field(&malicious, 0);
        assert!(pos.is_some(), "skip_der_field 应返回 Some");
        let bad_pos = pos.unwrap();
        assert!(
            bad_pos > malicious.len(),
            "BUG 确认：skip_der_field 返回越界 pos {} > data.len() {}",
            bad_pos,
            malicious.len()
        );
    }

    /// 🔴 BUG：der_field_content 在 pos > der.len() 时 panic（切片越界 DoS）
    /// 恶意 PEM 触发 skip_der_field 返回越界 pos，后续 der_field_content(&der[pos..]) panic
    #[test]
    fn bug_der_field_content_panics_on_out_of_bounds_pos() {
        let data = [0x30u8, 0x83, 0x00, 0x10, 0x00]; // 声明 length=4096
        if let Some(bad_pos) = skip_der_field(&data, 0) {
            assert!(bad_pos > data.len());
            let result = std::panic::catch_unwind(|| der_field_content(&data, bad_pos, 0x04));
            // 修复前：result 是 Err(panic)；修复后：result 是 Ok(None)
            assert!(
                result.is_ok(),
                "BUG: der_field_content 在 pos={} > len={} 时 panic（DoS），应优雅返回 None",
                bad_pos,
                data.len()
            );
            if let Ok(opt) = result {
                assert!(opt.is_none(), "越界 pos 应返回 None");
            }
        }
    }

    /// 🔴 边界：der_field_content 在 pos == der.len() 时安全（空切片合法）
    #[test]
    fn der_field_content_at_exact_len_is_safe() {
        let data = [0x30u8, 0x02, 0x01, 0x02];
        let result = der_field_content(&data, data.len(), 0x30);
        assert_eq!(result, None);
    }
}
