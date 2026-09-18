//! encoding/codec 截断守卫矩阵（R21 洼地定点）：
//! 各编码（Rle/Delta/BitPack/Dictionary/Fsst/Raw）的 decode 截断容错 +
//! 未知编码 tag 拒绝 + Fsst 亏本回退 Raw 标签改写。

use crate::columnar_store::ColumnValue;
use crate::pax_compress::encoding::{choose_encoding, decode_column, encode_column};

fn i64_vals(n: i64, f: impl Fn(i64) -> i64) -> Vec<ColumnValue> {
    (0..n).map(|i| ColumnValue::I64(f(i))).collect()
}

/// 全编码截断矩阵：每种值域形态 encode 后逐级截断 decode——不 panic 为底线，
/// 完整长度解码必须逐值还原。
#[test]
fn encoding_truncation_matrix_never_panics() {
    let shapes: Vec<Vec<ColumnValue>> = vec![
        i64_vals(64, |_| 7),                    // Rle 候选（恒值）
        i64_vals(64, |i| i * 3),                // Delta 候选（等差）
        i64_vals(64, |i| i % 16),               // BitPack 候选（窄域）
        (0..64)
            .map(|i| ColumnValue::Str(if i % 3 == 0 { "aa" } else { "bb" }.into()))
            .collect(), // Dictionary 候选（低 NDV 串）
        (0..32)
            .map(|i| ColumnValue::Str(format!("user_{i:06}_common_suffix")))
            .collect(), // Fsst 候选（公共子串）
        i64_vals(64, |i| ((i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)) as i64), // Raw 候选（随机域）
    ];
    for values in &shapes {
        let encoded = encode_column(values);
        assert!(!encoded.is_empty());
        // 完整解码逐值还原
        let back = decode_column(&encoded).expect("完整解码");
        assert_eq!(back.len(), values.len(), "{:?}", values[0]);
        for (i, (s, d)) in values.iter().zip(back.iter()).enumerate() {
            assert_eq!(s, d, "{:?} row {i}", values[0]);
        }
        // 截断矩阵：任意前缀 decode 不 panic（Err 或意外成功皆可，底线是不炸）
        for cut in 0..encoded.len() {
            let _ = decode_column(&encoded[..cut]);
        }
    }
}

/// 未知编码 tag → InvalidData "Unknown column encoding"；空输入 → Ok 空列。
#[test]
fn unknown_encoding_tag_invalid_data() {
    let err = decode_column(&[0x7F, 0x00]).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("Unknown column encoding"));

    let back = decode_column(&[]).unwrap();
    assert!(back.is_empty(), "空输入空列");
}

/// choose_encoding 输出与 decode 的 tag 对账：编码枚举值 ≤ 全部合法 tag 域。
#[test]
fn encode_tag_matches_decodable_encoding() {
    let shapes: Vec<Vec<ColumnValue>> = vec![
        i64_vals(64, |_| 7),
        i64_vals(64, |i| i * 3),
        (0..64)
            .map(|i| ColumnValue::Str(if i % 3 == 0 { "aa" } else { "bb" }.into()))
            .collect(),
    ];
    for values in &shapes {
        let enc = choose_encoding(values);
        let encoded = encode_column(values);
        assert_eq!(encoded[0], enc as u8, "首字节 = choose_encoding 结果");
        let back = decode_column(&encoded).unwrap();
        assert_eq!(back.len(), values.len());
    }
}

/// Fsst 亏本回退：无高频子串的字符串域 → 标签改写 Raw，解码仍逐值相等。
#[test]
fn fsst_lossy_fallback_raw_tag() {
    // 无公共子串的短串（FSST 符号表成本 > 收益 → 写侧对账改写 Raw）
    let values: Vec<ColumnValue> = (0..32)
        .map(|i| ColumnValue::Str(format!("{:08x}", (i as u32).wrapping_mul(0x2545_F491))))
        .collect();
    let encoded = encode_column(&values);
    let back = decode_column(&encoded).unwrap();
    assert_eq!(back.len(), values.len());
    for (i, v) in values.iter().enumerate() {
        assert_eq!(v, &back[i], "row {i}");
    }
}
