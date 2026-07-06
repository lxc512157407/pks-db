//! ROUND-17 深度边界/异常 Bug 猎杀：binary_codec（decoding + encoding）
//!
//! 目标：用畸形输入 + 边界值测出**真实源码 bug**，而非正常路径覆盖。
//! 遵循铁律 17：AAA + 精确断言 + 行为描述命名；铁律 9/12：真修非假修。

use pks_db::storage::binary_codec::{
    compare_encoded, decode_value_from_bytes, encode_value_to_bytes, eval_filter_binary,
    skip_value,
};
use pks_db::storage::pks_backend::CompactValue;
use serde_json::{json, Value};

/// 辅助：编码 CompactValue 到字节
fn encode_val(v: &CompactValue) -> Vec<u8> {
    let mut buf = Vec::new();
    encode_value_to_bytes(v, &mut buf);
    buf
}

// ============================================================================
// BUG-HUNT-1：skip_value 对畸形 object（key_len 越界）应返回 None，而非 panic
// 现状（bug）：skip_object_values_depth 缺少 key_len 越界检查，
//            pos += 4 + key_len 后 &bytes[pos..] 越界 panic。
//            对照 decode_object_value（L119 有 `if pos + key_len > bytes.len()` 守卫）。
// ============================================================================

#[test]
fn skip_value_object_with_huge_key_len_returns_none_not_panic() {
    // tag=0x07(object) + count=1 + key(tag=0x05) + key_len=0xFFFFFFFF(越界) + 无 key 数据
    // 这是完全畸形的字节流；skip_value 的契约是对畸形返回 None（见 tag 0x05 的同类守卫）。
    let malformed: &[u8] = &[
        0x07, // object
        0x01, 0x00, 0x00, 0x00, // count = 1
        0x05, // key tag
        0xFF, 0xFF, 0xFF, 0xFF, // key_len = u32::MAX（远超剩余字节）
    ];
    // 期望：返回 None（与 decode 路径一致）。bug 现状：panic（slice index out of bounds）。
    let result = std::panic::catch_unwind(|| skip_value(malformed));
    assert!(
        result.is_ok(),
        "skip_value 不应对畸形 object panic，应返回 None"
    );
    assert_eq!(
        result.unwrap(),
        None,
        "畸形 object（key_len 越界）应返回 None"
    );
}

#[test]
fn skip_value_object_with_key_len_slightly_over_returns_none_not_panic() {
    // count=1，key 声明 key_len=10，但实际只剩 0 字节 → 越界
    let malformed: &[u8] = &[
        0x07, // object
        0x01, 0x00, 0x00, 0x00, // count = 1
        0x05, // key tag
        0x0A, 0x00, 0x00, 0x00, // key_len = 10（超出剩余 0 字节）
    ];
    let result = std::panic::catch_unwind(|| skip_value(malformed));
    assert!(result.is_ok(), "不应 panic");
    assert_eq!(result.unwrap(), None);
}

// ============================================================================
// BUG-HUNT-2：JSON 路径编码的 F64 经 decode 往返必须保持值不变（数据完整性）
// 现状（bug）：encode_json_value 的 F64 分支 `bits ^ ((bits>>63)*ONES)` 缺少 `| SIGN`，
//            与 encode_value_to_bytes 的规范编码 `bits ^ ((bits>>63)*ONES | SIGN)` 不一致；
//            而 decode_value_from_bytes 的 F64 分支按「规范编码」反解，
//            导致经 JSON 路径（数组/对象内的浮点）编码再解码后浮点值被破坏。
// ============================================================================

#[test]
fn json_array_of_floats_roundtrips_unchanged() {
    // [1.5, 2.5, -3.25] 走 encode_json_value → F64 路径（as_i64/as_u64 均 None → as_f64）
    let original = CompactValue::Json(json!([1.5, 2.5, -3.25]));
    let bytes = encode_val(&original);
    let (decoded, _consumed) = decode_value_from_bytes(&bytes)
        .expect("合法编码的 JSON 浮点数组必须可解码");
    assert_eq!(
        decoded, original,
        "JSON 浮点数组编码→解码往返必须保持值不变（数据完整性不变量）"
    );
}

#[test]
fn json_object_with_float_value_roundtrips_unchanged() {
    let original = CompactValue::Json(json!({"score": 1.5, "temp": -0.5}));
    let bytes = encode_val(&original);
    let (decoded, _) = decode_value_from_bytes(&bytes).expect("必须可解码");
    assert_eq!(decoded, original, "JSON 对象浮点值往返必须不变");
}

#[test]
fn json_path_f64_encoding_matches_canonical_compactvalue_f64() {
    // 同一个浮点值，无论走 CompactValue::F64（规范路径）还是 CompactValue::Json(number)
    // （JSON 路径），编码出的字节必须一致——否则 decode 只能正确反解一种。
    let f = 1.5_f64;
    let canonical = encode_val(&CompactValue::F64(f));
    let via_json = encode_val(&CompactValue::Json(Value::from(f)));
    assert_eq!(
        canonical, via_json,
        "F64 经两条路径编码的字节必须一致（decode 只按规范反解）"
    );
}

#[test]
fn json_path_f64_preserves_total_order_with_canonical() {
    // 规范 F64 编码保持全序。经 JSON 路径编码的【有限】浮点也必须满足同一全序
    // （用于 eval_filter_binary 范围过滤）。
    // 注：serde_json 无法表示 ±inf/NaN（Value::from 映射为 Null），故此处仅用
    // 有限值；±inf 的全序由 CompactValue::F64 规范路径覆盖（见既有 codec 测试）。
    let big_neg = encode_val(&CompactValue::Json(Value::from(-100.5_f64)));
    let neg_one = encode_val(&CompactValue::Json(Value::from(-1.0_f64)));
    let zero = encode_val(&CompactValue::Json(Value::from(0.0_f64)));
    let one = encode_val(&CompactValue::Json(Value::from(1.0_f64)));
    let big_pos = encode_val(&CompactValue::Json(Value::from(100.5_f64)));

    // compare_encoded 对同 tag(0x04) 按 u64 LE 数值比较；规范编码下全序成立。
    assert_eq!(
        compare_encoded(&big_neg, &neg_one),
        Some(std::cmp::Ordering::Less),
        "-100.5 必须 < -1"
    );
    assert_eq!(
        compare_encoded(&neg_one, &zero),
        Some(std::cmp::Ordering::Less),
        "-1 必须 < 0"
    );
    assert_eq!(
        compare_encoded(&zero, &one),
        Some(std::cmp::Ordering::Less),
        "0 必须 < 1"
    );
    assert_eq!(
        compare_encoded(&one, &big_pos),
        Some(std::cmp::Ordering::Less),
        "1 必须 < 100.5"
    );
}

// ============================================================================
// 补充边界/异常测试（加固，预期当前即通过）
// ============================================================================

#[test]
fn skip_value_array_with_huge_count_but_truncated_returns_none_not_panic() {
    // count=0xFFFFFFFF 但无任何元素数据 → 应返回 None 而非 panic/OOM
    // （skip 路径不预分配 Vec，仅循环；首元素 skip 即因数据不足返回 None）
    let malformed: &[u8] = &[
        0x06, // array
        0xFF, 0xFF, 0xFF, 0xFF, // count = u32::MAX
    ];
    let result = std::panic::catch_unwind(|| skip_value(malformed));
    assert!(result.is_ok(), "不应 panic");
    assert_eq!(result.unwrap(), None);
}

#[test]
fn decode_array_with_huge_count_and_no_elements_returns_none_not_alloc() {
    // decode 路径用 Vec::with_capacity(count)；count=u32::MAX 会尝试巨量分配。
    // 这里用较小但超出实际数据的 count 验证返回 None（不 panic）。
    let malformed: &[u8] = &[
        0x06, // array
        0x02, 0x00, 0x00, 0x00, // count = 2（但无元素数据）
    ];
    assert_eq!(decode_value_from_bytes(malformed), None);
}

#[test]
fn decode_object_with_key_len_over_bounds_returns_none() {
    // decode 路径已有守卫；验证其稳健性（对照 skip 路径的缺失守卫）。
    let malformed: &[u8] = &[
        0x07, // object
        0x01, 0x00, 0x00, 0x00, // count = 1
        0x05, // key tag
        0xFF, 0xFF, 0xFF, 0xFF, // key_len 越界
    ];
    assert_eq!(decode_value_from_bytes(malformed), None);
}

#[test]
fn skip_value_deeply_nested_array_respects_recursion_limit() {
    // 嵌套深度 > MAX_RECURSION_DEPTH(128) 应返回 None，不栈溢出
    let mut bytes: Vec<u8> = Vec::new();
    for _ in 0..200 {
        bytes.push(0x06); // array
        bytes.extend_from_slice(&1u32.to_le_bytes()); // count = 1
    }
    // 最内层无元素 → 第 129 层起返回 None
    let result = std::panic::catch_unwind(|| skip_value(&bytes));
    assert!(result.is_ok(), "深度嵌套不应 panic/栈溢出");
    assert_eq!(result.unwrap(), None);
}

#[test]
fn eval_filter_binary_float_range_via_json_path_matches_canonical() {
    // 范围过滤：经 JSON 路径编码的字段值，其 GT/LT 语义必须与规范路径一致。
    let field = encode_val(&CompactValue::Json(Value::from(5.0_f64))); // 字段=5.0
    let filter = encode_val(&CompactValue::Json(Value::from(3.0_f64))); // 过滤值=3.0
    // op=2 (GT): field(5.0) > filter(3.0) → true
    assert!(
        eval_filter_binary(&field, &filter, 2),
        "5.0 > 3.0 经 JSON 路径应成立"
    );
    // op=4 (LT): field(5.0) < filter(3.0) → false
    assert!(
        !eval_filter_binary(&field, &filter, 4),
        "5.0 < 3.0 经 JSON 路径应不成立"
    );
}
