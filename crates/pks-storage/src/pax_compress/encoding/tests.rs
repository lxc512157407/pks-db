//! encoding 单元测试（自 encoding.rs 内嵌 mod tests 平移，第十九拆）。

use super::codec::*;
use super::*;

use crate::columnar_store::ColumnValue;

/// 表驱动往返矩阵（校验体系补课 ③）：全编码 × 边界档案。
///
/// 覆盖档案：空 / 单值 / 全 Null / 常量 / 顺序 / 小值域 / Null 交错 /
/// 空串 / Unicode / 超长串。各编码只测其类型前提内的组合——
/// Delta/BitPack 的 Null 守卫在 choose_encoding（有 Null 不选它们），
/// 这里不测越界组合（那是选择器的契约）。
macro_rules! rt {
    ($enc:expr, $encode:expr, $decode:expr, $values:expr) => {{
        let mut buf = Vec::new();
        $encode(&$values, &mut buf);
        let decoded = $decode(&buf).expect("decode 失败");
        assert_eq!(&decoded, $values, "{} roundtrip 不逐值一致", $enc);
    }};
}

#[test]
fn roundtrip_matrix_all_encodings() {
    // ── I64 系档案 × {Rle, Delta, BitPack} ──
    let i64_profiles: Vec<(&str, Vec<ColumnValue>)> = vec![
        ("empty", vec![]),
        ("single", vec![ColumnValue::I64(7)]),
        ("all-null", vec![ColumnValue::Null; 64]),
        ("const", vec![ColumnValue::I64(42); 512]),
        ("seq", (0..1000i64).map(ColumnValue::I64).collect()),
        (
            "small-range",
            (0..300i64).map(|i| ColumnValue::I64(i % 100)).collect(),
        ),
    ];
    for (name, values) in &i64_profiles {
        // RLE：Null 安全（encode_single_value 走 Null 标签）
        rt!(format!("RLE/{}", name), encode_rle, decode_rle, values);
        if !values.iter().any(|v| v.is_null()) {
            // Delta/BitPack：Null 由 choose_encoding 挡，前提内才测
            rt!(
                format!("Delta/{}", name),
                encode_delta,
                decode_delta,
                values
            );
            rt!(
                format!("BitPack/{}", name),
                encode_bitpack,
                decode_bitpack,
                values
            );
        }
    }

    // ── Str 系档案 × {Dictionary, Fsst, Raw} ──
    let str_profiles: Vec<(&str, Vec<ColumnValue>)> = vec![
        ("empty", vec![]),
        ("single", vec![ColumnValue::Str("hello".into())]),
        ("all-null", vec![ColumnValue::Null; 64]),
        ("empty-strings", vec![ColumnValue::Str(String::new()); 256]),
        (
            "low-cardinality",
            (0..512i64)
                .map(|i| ColumnValue::Str(format!("k{}", i % 8)))
                .collect(),
        ),
        ("high-cardinality-long", tpc_h_like_comments(2048)),
        (
            "unicode-mix",
            (0..256i64)
                .map(|i| ColumnValue::Str(format!("备注-{}-日本語-٧عربية-🎉", i % 13)))
                .collect(),
        ),
        (
            "very-long",
            (0..64i64)
                .map(|i| ColumnValue::Str("x".repeat(1024) + &i.to_string()))
                .collect(),
        ),
        (
            "null-interleaved",
            (0..512i64)
                .map(|i| {
                    if i % 7 == 0 {
                        ColumnValue::Null
                    } else {
                        ColumnValue::Str(format!("row-{}", i % 40))
                    }
                })
                .collect(),
        ),
    ];
    for (name, values) in &str_profiles {
        rt!(
            format!("Dictionary/{}", name),
            encode_dictionary,
            decode_dictionary,
            values
        );
        rt!(
            format!("Fsst/{}", name),
            |v: &[ColumnValue], b: &mut Vec<u8>| b.extend_from_slice(&encode_fsst_payload(v)),
            decode_fsst,
            values
        );
        // Raw：serialize/deserialize 全档案
        let raw = crate::pax_compress::serialize_column_values(values);
        let back = crate::pax_compress::deserialize_column(&raw).expect("raw decode");
        assert_eq!(back, *values, "Raw/{} roundtrip", name);
    }

    // ── 端到端：encode_column（自动选码）全档案往返 ──
    for (name, values) in i64_profiles.iter().chain(str_profiles.iter()) {
        let enc = encode_column(values);
        let dec = decode_column(&enc).expect("decode_column 失败");
        assert_eq!(dec, *values, "auto/{} roundtrip", name);
    }
}

// ── FSST（plan36 S1b 口径） ──────────────────────────────────

/// TPC-H 风格的评论文本：高基数 + 高频子串（"regular accounts"、
/// "special requests"、"carefully " 等），FSST 的目标剖面。
fn tpc_h_like_comments(n: usize) -> Vec<ColumnValue> {
    let words = [
        "regular",
        "accounts",
        "special",
        "requests",
        "carefully",
        "final",
        "quickly",
        "silently",
        "alongside",
        "the",
        "furiously",
        "express",
        "packages",
    ];
    (0..n)
        .map(|i| {
            let mut s = String::new();
            for j in 0..6 {
                s.push_str(words[(i * 3 + j * 7 + i / 5) % words.len()]);
                s.push(' ');
            }
            s.push_str(&format!(" id-{:06} entry-{:03}", i % 1000, i % 137));
            ColumnValue::Str(s)
        })
        .collect()
}

#[test]
fn fsst_chosen_for_high_cardinality_long_strings() {
    let values = tpc_h_like_comments(2048);
    let unique: std::collections::HashSet<_> = values
        .iter()
        .filter_map(|v| match v {
            ColumnValue::Str(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    assert!(unique.len() > values.len() / 2, "前置：高基数");
    assert_eq!(choose_encoding(&values), ColumnEncoding::Fsst);
}

#[test]
fn fsst_roundtrip_with_nulls_and_unicode() {
    let mut values = tpc_h_like_comments(3000);
    // 混入 Null 与 Unicode
    for i in (0..values.len()).step_by(7) {
        values[i] = ColumnValue::Null;
    }
    for i in (0..values.len()).step_by(11) {
        values[i] = ColumnValue::Str(format!("备注 特別記事 {} ٧عربية", i));
    }
    let encoded = encode_column(&values);
    assert_eq!(encoded[0], ColumnEncoding::Fsst as u8, "应选 FSST");
    let decoded = decode_column(&encoded).unwrap();
    assert_eq!(decoded, values, "FSST roundtrip 逐值一致");
}

#[test]
fn fsst_compresses_repetitive_text() {
    let values = tpc_h_like_comments(4096);
    let encoded = encode_column(&values);
    assert_eq!(encoded[0], ColumnEncoding::Fsst as u8);
    let raw_size = crate::pax_compress::serialize_column_values(&values).len();
    assert!(
        encoded.len() < raw_size,
        "FSST 应压缩重复子串文本：encoded {} vs raw {}",
        encoded.len(),
        raw_size
    );
}

#[test]
fn fsst_falls_back_to_raw_when_no_gain() {
    // 高熵字符串（确定性 LCG）：无高频子串，FSST 表开销倒挂 → 回退 Raw
    let mut state = 0x2545F4914F6CDD1Du64;
    let values: Vec<ColumnValue> = (0..1024)
        .map(|_| {
            let mut s = String::with_capacity(48);
            for _ in 0..48 {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                s.push((b'a' + ((state >> 33) % 26) as u8) as char);
            }
            ColumnValue::Str(s)
        })
        .collect();
    let encoded = encode_column(&values);
    // 选择器可能直接选 Raw（平均长 48 ≥ 8、字节量 48KB 达标 → 会进
    // Fsst 候选），encode 侧大小对账再回退——两种路径标签都应为 Raw
    assert_eq!(encoded[0], ColumnEncoding::Raw as u8);
    let decoded = decode_column(&encoded).unwrap();
    assert_eq!(decoded, values);
}

#[test]
fn fsst_from_u8_roundtrip() {
    assert_eq!(ColumnEncoding::from_u8(0x05), Some(ColumnEncoding::Fsst));
    assert_eq!(ColumnEncoding::Fsst as u8, 0x05);
}

#[test]
fn choose_rle_for_repetitive_i64() {
    let values = vec![ColumnValue::I64(42); 100];
    assert_eq!(choose_encoding(&values), ColumnEncoding::Rle);
}

#[test]
fn choose_delta_for_sequential_i64() {
    let values: Vec<ColumnValue> = (0..1000i64).map(ColumnValue::I64).collect();
    assert_eq!(choose_encoding(&values), ColumnEncoding::Delta);
}

#[test]
fn choose_bitpack_for_small_range_i64() {
    // 非连续、小范围值 → 大 delta 不在 i8 范围 → BitPack
    // 值域 [0, 200] 但 delta 会超过 127（如 0→200 = 200 > 127）
    let values: Vec<ColumnValue> = vec![
        ColumnValue::I64(200),
        ColumnValue::I64(0),
        ColumnValue::I64(150),
        ColumnValue::I64(10),
        ColumnValue::I64(199),
        ColumnValue::I64(5),
        ColumnValue::I64(180),
        ColumnValue::I64(20),
        ColumnValue::I64(170),
        ColumnValue::I64(1),
    ];
    // max delta: 0-200=-200 < -128 → 不满足 Delta → 检查 BitPack
    // 值域 [0, 200] ≤ 255 → BitPack
    assert_eq!(choose_encoding(&values), ColumnEncoding::BitPack);
}

#[test]
fn choose_dictionary_for_low_cardinality_str() {
    let values: Vec<ColumnValue> = (0..100)
        .map(|i| {
            ColumnValue::Str(
                match i % 3 {
                    0 => "active",
                    1 => "inactive",
                    _ => "deleted",
                }
                .into(),
            )
        })
        .collect();
    assert_eq!(choose_encoding(&values), ColumnEncoding::Dictionary);
}

#[test]
fn rle_roundtrip() {
    let values = vec![
        ColumnValue::I64(1),
        ColumnValue::I64(1),
        ColumnValue::I64(1),
        ColumnValue::I64(2),
        ColumnValue::I64(2),
        ColumnValue::I64(3),
    ];
    let encoded = encode_column(&values);
    let decoded = decode_column(&encoded).unwrap();
    assert_eq!(values, decoded);
}

#[test]
fn delta_roundtrip() {
    let values: Vec<ColumnValue> = (0..100i64).map(ColumnValue::I64).collect();
    let encoded = encode_column(&values);
    let decoded = decode_column(&encoded).unwrap();
    assert_eq!(values, decoded);
}

#[test]
fn bitpack_roundtrip() {
    let values = vec![
        ColumnValue::I64(5),
        ColumnValue::I64(3),
        ColumnValue::I64(7),
        ColumnValue::I64(1),
        ColumnValue::I64(9),
        ColumnValue::I64(2),
        ColumnValue::I64(8),
        ColumnValue::I64(4),
        ColumnValue::I64(6),
    ];
    let encoded = encode_column(&values);
    let decoded = decode_column(&encoded).unwrap();
    assert_eq!(values, decoded);
}

#[test]
fn dictionary_roundtrip() {
    let values: Vec<ColumnValue> = (0..50)
        .map(|i| {
            ColumnValue::Str(
                match i % 3 {
                    0 => "red",
                    1 => "green",
                    _ => "blue",
                }
                .into(),
            )
        })
        .collect();
    let encoded = encode_column(&values);
    let decoded = decode_column(&encoded).unwrap();
    assert_eq!(values, decoded);
}

#[test]
fn raw_fallback_for_short_data() {
    let values = vec![ColumnValue::I64(1), ColumnValue::I64(2)];
    assert_eq!(choose_encoding(&values), ColumnEncoding::Raw);
}

#[test]
fn rle_compression_ratio() {
    // 10000 个相同值 → RLE 应远小于原始大小
    let values = vec![ColumnValue::I64(42); 10000];
    let encoded = encode_column(&values);
    // RLE: 1 byte type + 4 byte count + 1 byte tag + 8 byte value = 14 bytes
    // vs Raw: 10000 * 9 bytes = 90000 bytes
    assert!(
        encoded.len() < 100,
        "RLE 编码后应远小于原始大小，实际 {} bytes",
        encoded.len()
    );
}
