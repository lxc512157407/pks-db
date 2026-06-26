//! binary_codec encoding 集成测试（铁律 16：public API 测试必须在 tests/）
//!
//! 覆盖 `encode_i64_ordered`、`compare_encoded`、`eval_filter_binary`、
//! `encode_value_to_bytes` 的全部代码路径。
//! 遵循铁律 17：AAA 三段式 + 精确断言 + 行为描述命名。

use pks_db::storage::binary_codec::{
    compare_encoded, encode_i64_ordered, encode_value_to_bytes, eval_filter_binary,
};
use pks_db::storage::pks_backend::CompactValue;
use std::cmp::Ordering;

// ============================================================================
// encode_i64_ordered 测试
// ============================================================================

/// 零值编码：符号位翻转后应为 0x8000_0000_0000_0000
#[test]
fn encode_i64_zero_maps_to_mid_u64() {
    // Arrange - 零值
    let v: i64 = 0;

    // Act - 编码为排序保持 u64
    let encoded = encode_i64_ordered(v);

    // Assert - 零应映射到 u64 中位
    assert_eq!(encoded, 0x8000000000000000, "i64 零值应映射到 u64 中点");
}

/// i64::MIN 应编码为 u64 最小值（全零）
#[test]
fn encode_i64_min_maps_to_u64_min() {
    // Arrange - i64 最小值
    let v = i64::MIN;

    // Act - 编码
    let encoded = encode_i64_ordered(v);

    // Assert - 翻转为零
    assert_eq!(encoded, 0, "i64::MIN 应映射到 u64::MIN");
}

/// i64::MAX 应编码为 u64 最大值（全一）
#[test]
fn encode_i64_max_maps_to_u64_max() {
    // Arrange - i64 最大值
    let v = i64::MAX;

    // Act - 编码
    let encoded = encode_i64_ordered(v);

    // Assert - 翻转为最大值
    assert_eq!(encoded, u64::MAX, "i64::MAX 应映射到 u64::MAX");
}

/// 负数 -1 编码应在 0 编码的前面
#[test]
fn encode_i64_negative_one_less_than_zero() {
    // Arrange - 负一和零
    let neg_one = -1i64;
    let zero = 0i64;

    // Act - 编码
    let enc_neg = encode_i64_ordered(neg_one);
    let enc_zero = encode_i64_ordered(zero);

    // Assert - 保持排序
    assert!(enc_neg < enc_zero, "负数 -1 编码应小于 0 的编码");
}

/// 保持单调递增：a < b ⇒ encode(a) < encode(b)
#[test]
fn encode_i64_preserves_monotonic_order() {
    // Arrange - 各种 i64 值
    let values = [i64::MIN, -1000000, -1000, -1, 0, 1, 1000, 1000000, i64::MAX];

    // Act & Assert - 逐对验证单调性
    for i in 0..values.len() - 1 {
        let a = values[i];
        let b = values[i + 1];
        let ea = encode_i64_ordered(a);
        let eb = encode_i64_ordered(b);
        assert!(
            ea < eb,
            "i64 排序保持失败: encode({})={} 应 < encode({})={}",
            a,
            ea,
            b,
            eb
        );
    }
}

// ============================================================================
// compare_encoded 测试
// ============================================================================

/// 空输入应返回 None
#[test]
fn compare_encoded_empty_input_returns_none() {
    // Arrange - 空字节序列
    let a: &[u8] = &[];
    let b = &[0x00];

    // Act - 比较
    let result_empty = compare_encoded(&[], &[]);
    let result_first_empty = compare_encoded(&[], b);
    let result_second_empty = compare_encoded(a, &[]);

    // Assert
    assert_eq!(result_empty, None, "两个空输入应返回 None");
    assert_eq!(result_first_empty, None, "第一个空输入应返回 None");
    assert_eq!(result_second_empty, None, "第二个空输入应返回 None");
}

/// 不同 tag 按 tag 值排序
#[test]
fn compare_encoded_different_tags_ordered_by_tag() {
    // Arrange - 不同 tag 的编码值: Null(0x00) vs I64(0x02)
    let null_val = &[0x00];
    let i64_val = &[0x02, 0, 0, 0, 0, 0, 0, 0, 0];

    // Act - 比较不同 tag
    let result = compare_encoded(null_val, i64_val);

    // Assert - Null(tag=0) < I64(tag=2)
    assert_eq!(result, Some(Ordering::Less), "Null tag 应小于 I64 tag");
}

/// 相同 tag Null(0x00) 比较应返回 Equal
#[test]
fn compare_encoded_null_tag_returns_equal() {
    // Arrange - 两个 Null 编码
    let a = &[0x00];
    let b = &[0x00];

    // Act - 比较
    let result = compare_encoded(a, b);

    // Assert
    assert_eq!(result, Some(Ordering::Equal), "两个 Null 应相等");
}

/// 相同 tag Bool(0x01) 按第二字节比较
#[test]
fn compare_encoded_bool_compares_second_byte() {
    // Arrange - Bool 编码: [tag, value]
    let false_val = &[0x01, 0x00];
    let true_val = &[0x01, 0x01];

    // Act - 比较
    let result_lt = compare_encoded(false_val, true_val);
    let result_eq = compare_encoded(true_val, true_val);
    let result_gt = compare_encoded(true_val, false_val);

    // Assert
    assert_eq!(result_lt, Some(Ordering::Less));
    assert_eq!(result_eq, Some(Ordering::Equal));
    assert_eq!(result_gt, Some(Ordering::Greater));
}

/// 相同 tag 数值(0x02-0x04) 按 8 字节比较；长度不足返回 None
#[test]
fn compare_encoded_numeric_short_data_returns_none() {
    // Arrange - I64 tag 但数据不足 9 字节
    let short = &[0x02, 0x00, 0x00, 0x00]; // 只有 4 字节
    let full = &[0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]; // 9 字节

    // Act - 比较短数据
    let result = compare_encoded(short, full);

    // Assert
    assert_eq!(result, None, "数值编码不足 9 字节应返回 None");
}

/// 相同 tag 数值比较应正确
#[test]
fn compare_encoded_numeric_values_correctly() {
    // Arrange - 编码两个不同 I64 值
    let mut buf_a = Vec::new();
    let mut buf_b = Vec::new();
    encode_value_to_bytes(&CompactValue::I64(100), &mut buf_a);
    encode_value_to_bytes(&CompactValue::I64(200), &mut buf_b);

    // Act - 比较编码值
    let result = compare_encoded(&buf_a, &buf_b);

    // Assert
    assert_eq!(result, Some(Ordering::Less), "100 应小于 200");
}

/// 相同 tag String(0x05) 按数据区域比较
#[test]
fn compare_encoded_string_compares_data_region() {
    // Arrange - 编码两个字符串
    let mut buf_a = Vec::new();
    let mut buf_b = Vec::new();
    encode_value_to_bytes(&CompactValue::String("abc".into()), &mut buf_a);
    encode_value_to_bytes(&CompactValue::String("abd".into()), &mut buf_b);

    // Act - 比较
    let result = compare_encoded(&buf_a, &buf_b);

    // Assert
    assert_eq!(result, Some(Ordering::Less), "'abc' 应小于 'abd'");
}

/// 未知 tag 比较应返回 None
#[test]
fn compare_encoded_unknown_tag_returns_none() {
    // Arrange - 使用不存在的高 tag 值
    let a = &[0xFF];
    let b = &[0xFF];

    // Act - 比较
    let result = compare_encoded(a, b);

    // Assert
    assert_eq!(result, None, "未知 tag 应返回 None");
}

// ============================================================================
// eval_filter_binary 测试
// ============================================================================

/// 辅助：编码 CompactValue 到字节
fn encode_val(v: &CompactValue) -> Vec<u8> {
    let mut buf = Vec::new();
    encode_value_to_bytes(v, &mut buf);
    buf
}

/// EQ 操作符 (op=0)：相等时返回 true
#[test]
fn eval_filter_binary_eq_operator_returns_true_for_equal() {
    // Arrange - 两个相同 I64(100)
    let field = encode_val(&CompactValue::I64(100));
    let filter = encode_val(&CompactValue::I64(100));

    // Act - 评估 EQ
    let result = eval_filter_binary(&field, &filter, 0);

    // Assert
    assert!(result, "EQ: 100==100 应返回 true");
}

/// EQ 操作符：不等时返回 false
#[test]
fn eval_filter_binary_eq_operator_returns_false_for_unequal() {
    // Arrange - 不同值
    let field = encode_val(&CompactValue::I64(100));
    let filter = encode_val(&CompactValue::I64(200));

    // Act - EQ 不等
    let result = eval_filter_binary(&field, &filter, 0);

    // Assert
    assert!(!result, "EQ: 100!=200 应返回 false");
}

/// NE 操作符 (op=1)
#[test]
fn eval_filter_binary_ne_operator() {
    // Arrange
    let field = encode_val(&CompactValue::I64(100));
    let filter = encode_val(&CompactValue::I64(100));

    // Act - NE
    let equal_case = eval_filter_binary(&field, &filter, 1);
    let ne_case = eval_filter_binary(&field, &encode_val(&CompactValue::I64(200)), 1);

    // Assert
    assert!(!equal_case, "NE: 100!=100 应返回 false");
    assert!(ne_case, "NE: 100!=200 应返回 true");
}

/// GT 操作符 (op=2)
#[test]
fn eval_filter_binary_gt_operator() {
    // Arrange
    let field = encode_val(&CompactValue::I64(200));

    // Act - GT
    let gt = eval_filter_binary(&field, &encode_val(&CompactValue::I64(100)), 2);
    let eq = eval_filter_binary(&field, &encode_val(&CompactValue::I64(200)), 2);
    let lt = eval_filter_binary(&field, &encode_val(&CompactValue::I64(300)), 2);

    // Assert
    assert!(gt, "GT: 200>100 应返回 true");
    assert!(!eq, "GT: 200>200 应返回 false");
    assert!(!lt, "GT: 200>300 应返回 false");
}

/// GTE 操作符 (op=3)
#[test]
fn eval_filter_binary_gte_operator() {
    // Arrange
    let field = encode_val(&CompactValue::I64(200));

    // Act - GTE
    let gt = eval_filter_binary(&field, &encode_val(&CompactValue::I64(100)), 3);
    let eq = eval_filter_binary(&field, &encode_val(&CompactValue::I64(200)), 3);
    let lt = eval_filter_binary(&field, &encode_val(&CompactValue::I64(300)), 3);

    // Assert
    assert!(gt, "GTE: 200>=100 应返回 true");
    assert!(eq, "GTE: 200>=200 应返回 true");
    assert!(!lt, "GTE: 200>=300 应返回 false");
}

/// LT 操作符 (op=4)
#[test]
fn eval_filter_binary_lt_operator() {
    // Arrange
    let field = encode_val(&CompactValue::I64(100));

    // Act - LT
    let lt = eval_filter_binary(&field, &encode_val(&CompactValue::I64(200)), 4);
    let eq = eval_filter_binary(&field, &encode_val(&CompactValue::I64(100)), 4);
    let gt = eval_filter_binary(&field, &encode_val(&CompactValue::I64(50)), 4);

    // Assert
    assert!(lt, "LT: 100<200 应返回 true");
    assert!(!eq, "LT: 100<100 应返回 false");
    assert!(!gt, "LT: 100<50 应返回 false");
}

/// LTE 操作符 (op=5)
#[test]
fn eval_filter_binary_lte_operator() {
    // Arrange
    let field = encode_val(&CompactValue::I64(100));

    // Act - LTE
    let lt = eval_filter_binary(&field, &encode_val(&CompactValue::I64(200)), 5);
    let eq = eval_filter_binary(&field, &encode_val(&CompactValue::I64(100)), 5);
    let gt = eval_filter_binary(&field, &encode_val(&CompactValue::I64(50)), 5);

    // Assert
    assert!(lt, "LTE: 100<=200 应返回 true");
    assert!(eq, "LTE: 100<=100 应返回 true");
    assert!(!gt, "LTE: 100<=50 应返回 false");
}

/// 未知操作符 (op >= 6) 应返回 false
#[test]
fn eval_filter_binary_unknown_op_returns_false() {
    // Arrange
    let field = encode_val(&CompactValue::I64(100));
    let filter = encode_val(&CompactValue::I64(100));

    // Act - 未知 op
    let result = eval_filter_binary(&field, &filter, 6);

    // Assert
    assert!(!result, "未知操作符应返回 false");
}

/// compare_encoded 返回 None 时 eval_filter 应返回 false
#[test]
fn eval_filter_binary_returns_false_when_compare_fails() {
    // Arrange - 使用空字节使 compare 返回 None
    let field: &[u8] = &[];
    let filter: &[u8] = &[];

    // Act - 评估（空值应触发 compare_encoded 返回 None）
    let result = eval_filter_binary(field, filter, 0);

    // Assert - None 导致 false
    assert!(!result, "compare 返回 None 时应返回 false");
}

/// 不同类型 UTF-8 字符串应正确比较
#[test]
fn eval_filter_binary_string_comparison_works() {
    // Arrange
    let apple = encode_val(&CompactValue::String("apple".into()));
    let banana = encode_val(&CompactValue::String("banana".into()));

    // Act & Assert - 字典序
    assert!(
        eval_filter_binary(&apple, &banana, 4),
        "LT: 'apple' < 'banana'"
    );
    assert!(
        eval_filter_binary(&banana, &apple, 2),
        "GT: 'banana' > 'apple'"
    );
}

// ============================================================================
// encode_value_to_bytes 测试
// ============================================================================

/// Null 编码为单字节 0x00
#[test]
fn encode_null_produces_single_zero_byte() {
    // Arrange
    let mut buf = Vec::new();

    // Act - 编码 Null
    encode_value_to_bytes(&CompactValue::Null, &mut buf);

    // Assert
    assert_eq!(buf, vec![0x00], "Null 应编码为 [0x00]");
}

/// Bool(true) 编码为 [0x01, 0x01]
#[test]
fn encode_bool_true_is_01_01() {
    // Arrange
    let mut buf = Vec::new();

    // Act - 编码 true
    encode_value_to_bytes(&CompactValue::Bool(true), &mut buf);

    // Assert
    assert_eq!(buf, vec![0x01, 0x01], "Bool(true) 应编码为 [0x01, 0x01]");
}

/// Bool(false) 编码为 [0x01, 0x00]
#[test]
fn encode_bool_false_is_01_00() {
    // Arrange
    let mut buf = Vec::new();

    // Act - 编码 false
    encode_value_to_bytes(&CompactValue::Bool(false), &mut buf);

    // Assert
    assert_eq!(buf, vec![0x01, 0x00], "Bool(false) 应编码为 [0x01, 0x00]");
}

/// I64 编码格式：tag(0x02) + encode_i64_ordered(v) 的 8 字节 LE
#[test]
fn encode_i64_format_tag_plus_ordered_eight_bytes() {
    // Arrange
    let mut buf = Vec::new();
    let v: i64 = 42;

    // Act - 编码 I64
    encode_value_to_bytes(&CompactValue::I64(v), &mut buf);

    // Assert - tag + 8 字节 = 9 字节
    assert_eq!(buf.len(), 9, "I64 编码应为 9 字节");
    assert_eq!(buf[0], 0x02, "I64 tag 应为 0x02");

    // 验证 8 字节是 encode_i64_ordered 的小端序结果
    let expected_ordered = encode_i64_ordered(v);
    let stored: [u8; 8] = buf[1..9].try_into().unwrap();
    assert_eq!(
        u64::from_le_bytes(stored),
        expected_ordered,
        "8 字节数据应对应 encode_i64_ordered"
    );
}

/// U64 编码格式：tag(0x03) + 8 字节 LE
#[test]
fn encode_u64_format_tag_plus_eight_bytes_le() {
    // Arrange
    let mut buf = Vec::new();
    let v: u64 = 0xDEAD_BEEF_CAFE_BABE;

    // Act - 编码 U64
    encode_value_to_bytes(&CompactValue::U64(v), &mut buf);

    // Assert
    assert_eq!(buf.len(), 9);
    assert_eq!(buf[0], 0x03, "U64 tag 应为 0x03");
    let stored = u64::from_le_bytes(buf[1..9].try_into().unwrap());
    assert_eq!(stored, v, "U64 LE 恢复应等于原始值");
}

/// F64 编码格式：tag(0x04) + 符号-大小序编码的 8 字节
#[test]
fn encode_f64_ordering_is_correct() {
    // Arrange - 正负 f64 和零
    let mut pos_buf = Vec::new();
    let mut neg_buf = Vec::new();
    let mut zero_buf = Vec::new();

    // Act - 编码 +1.0, -1.0, 0.0
    encode_value_to_bytes(&CompactValue::F64(1.0), &mut pos_buf);
    encode_value_to_bytes(&CompactValue::F64(-1.0), &mut neg_buf);
    encode_value_to_bytes(&CompactValue::F64(0.0), &mut zero_buf);

    // Assert - tag 正确和 compare_encoded 排序正确（已修复 L136 LE→u64 数值比较 bug）
    assert_eq!(pos_buf[0], 0x04, "F64 tag 应为 0x04");
    assert_eq!(pos_buf.len(), 9);
    assert_eq!(neg_buf.len(), 9);
    assert_eq!(zero_buf.len(), 9);

    // 使用 compare_encoded 验证排序（修复后以 u64 数值比较）
    assert_eq!(
        compare_encoded(&pos_buf, &neg_buf),
        Some(Ordering::Greater),
        "正 f64 > 负 f64"
    );
    assert_eq!(
        compare_encoded(&zero_buf, &neg_buf),
        Some(Ordering::Greater),
        "零 > 负 f64"
    );
    assert_eq!(
        compare_encoded(&pos_buf, &zero_buf),
        Some(Ordering::Greater),
        "正 f64 > 零"
    );
}

/// F64 零值应正确编码
#[test]
fn encode_f64_zero_encodes_correctly() {
    // Arrange
    let mut buf = Vec::new();

    // Act
    encode_value_to_bytes(&CompactValue::F64(0.0), &mut buf);

    // Assert - tag 正确，9 字节
    assert_eq!(buf[0], 0x04);
    assert_eq!(buf.len(), 9);
}

/// String 编码格式：tag(0x05) + len(4B LE) + UTF-8 字节
#[test]
fn encode_string_format_tag_len_data() {
    // Arrange
    let mut buf = Vec::new();
    let s = "hello";

    // Act - 编码 String
    encode_value_to_bytes(&CompactValue::String(s.into()), &mut buf);

    // Assert
    assert_eq!(buf[0], 0x05, "String tag 应为 0x05");
    let len = u32::from_le_bytes(buf[1..5].try_into().unwrap()) as usize;
    assert_eq!(len, s.len(), "长度应匹配");
    assert_eq!(&buf[5..], s.as_bytes(), "数据应匹配");
    assert_eq!(buf.len(), 5 + s.len(), "总长度应为 5+len");
}

/// SmallStr 编码格式与 String 相同（tag=0x05）
#[test]
fn encode_small_str_produces_same_format_as_string() {
    // Arrange
    let mut small_buf = Vec::new();
    let s = "hi";

    // 需要导入 SmallStr
    let small = pks_db::storage::pks_backend::SmallStr::new(s).unwrap();

    // Act
    encode_value_to_bytes(&CompactValue::SmallStr(small), &mut small_buf);

    // Assert
    assert_eq!(small_buf[0], 0x05, "SmallStr tag 应为 0x05");
}

/// Json Null 编码为 [0x00]
#[test]
fn encode_json_null_is_00() {
    // Arrange
    let mut buf = Vec::new();

    // Act - 通过 CompactValue::Json 编码 null
    encode_value_to_bytes(&CompactValue::Json(serde_json::Value::Null), &mut buf);

    // Assert
    assert_eq!(buf, vec![0x00], "Json Null 应编码为 [0x00]");
}

/// Json Bool 编码格式
#[test]
fn encode_json_bool_produces_correct_format() {
    // Arrange
    let mut buf_true = Vec::new();
    let mut buf_false = Vec::new();

    // Act
    encode_value_to_bytes(
        &CompactValue::Json(serde_json::Value::Bool(true)),
        &mut buf_true,
    );
    encode_value_to_bytes(
        &CompactValue::Json(serde_json::Value::Bool(false)),
        &mut buf_false,
    );

    // Assert
    assert_eq!(
        buf_true,
        vec![0x01, 0x01],
        "Json Bool(true) 应编码为 [0x01,0x01]"
    );
    assert_eq!(
        buf_false,
        vec![0x01, 0x00],
        "Json Bool(false) 应编码为 [0x01,0x00]"
    );
}

/// Json Number 编码：I64 → tag 0x02
#[test]
fn encode_json_i64_produces_tag_02() {
    // Arrange
    let mut buf = Vec::new();

    // Act - 编码 Json i64
    encode_value_to_bytes(&CompactValue::Json(serde_json::json!(42i64)), &mut buf);

    // Assert
    assert_eq!(buf[0], 0x02, "Json i64 应编码为 tag 0x02");
    assert_eq!(buf.len(), 9);
}

/// Json Number 编码：U64 → tag 0x03（当值超出 i64 范围时）
#[test]
fn encode_json_u64_overflow_produces_tag_03() {
    // Arrange
    let mut buf = Vec::new();
    let big = u64::MAX; // 超出 i64 范围

    // Act - 编码 Json u64
    encode_value_to_bytes(&CompactValue::Json(serde_json::json!(big)), &mut buf);

    // Assert
    assert_eq!(buf[0], 0x03, "超出 i64 范围应回退到 tag 0x03");
    assert_eq!(buf.len(), 9);
}

/// Json Number 编码：F64 → tag 0x04
#[test]
fn encode_json_f64_produces_tag_04() {
    // Arrange
    let mut buf = Vec::new();

    // Act - 编码浮点数
    encode_value_to_bytes(&CompactValue::Json(serde_json::json!(3.14)), &mut buf);

    // Assert
    assert_eq!(buf[0], 0x04, "Json f64 应编码为 tag 0x04");
    assert_eq!(buf.len(), 9);
}

/// Json String 编码格式
#[test]
fn encode_json_string_produces_tag_05_with_len_and_utf8() {
    // Arrange
    let mut buf = Vec::new();
    let s = "test_string";

    // Act
    encode_value_to_bytes(
        &CompactValue::Json(serde_json::Value::String(s.into())),
        &mut buf,
    );

    // Assert
    assert_eq!(buf[0], 0x05, "Json String tag 应为 0x05");
    let len = u32::from_le_bytes(buf[1..5].try_into().unwrap()) as usize;
    assert_eq!(len, s.len(), "长度应匹配");
    assert_eq!(&buf[5..], s.as_bytes());
}

/// Json Array 编码格式：tag(0x06) + count(4B) + 逐元素
#[test]
fn encode_json_array_produces_tag_06_with_count_and_elements() {
    // Arrange
    let mut buf = Vec::new();
    let arr = serde_json::json!([1, 2, 3]);

    // Act
    encode_value_to_bytes(&CompactValue::Json(arr), &mut buf);

    // Assert
    assert_eq!(buf[0], 0x06, "Array tag 应为 0x06");
    let count = u32::from_le_bytes(buf[1..5].try_into().unwrap());
    assert_eq!(count, 3, "count 应为 3");
}

/// Json Object 编码格式：tag(0x07) + count(4B) + 逐键值对
#[test]
fn encode_json_object_produces_tag_07_with_count() {
    // Arrange
    let mut buf = Vec::new();
    let obj = serde_json::json!({"a": 1, "b": "x"});

    // Act
    encode_value_to_bytes(&CompactValue::Json(obj), &mut buf);

    // Assert
    assert_eq!(buf[0], 0x07, "Object tag 应为 0x07");
    let count = u32::from_le_bytes(buf[1..5].try_into().unwrap());
    assert_eq!(count, 2, "count 应为 2");
}

/// 空 Json Array 编码
#[test]
fn encode_json_empty_array() {
    // Arrange
    let mut buf = Vec::new();

    // Act
    encode_value_to_bytes(&CompactValue::Json(serde_json::json!([])), &mut buf);

    // Assert
    assert_eq!(buf[0], 0x06);
    let count = u32::from_le_bytes(buf[1..5].try_into().unwrap());
    assert_eq!(count, 0, "空数组 count 应为 0");
    assert_eq!(buf.len(), 5, "空数组仅含 tag+count");
}

/// 空 Json Object 编码
#[test]
fn encode_json_empty_object() {
    // Arrange
    let mut buf = Vec::new();

    // Act
    encode_value_to_bytes(&CompactValue::Json(serde_json::json!({})), &mut buf);

    // Assert
    assert_eq!(buf[0], 0x07);
    let count = u32::from_le_bytes(buf[1..5].try_into().unwrap());
    assert_eq!(count, 0);
    assert_eq!(buf.len(), 5, "空对象仅含 tag+count");
}

/// 嵌套 Json Array 编码
#[test]
fn encode_json_nested_array() {
    // Arrange
    let mut buf = Vec::new();

    // Act
    encode_value_to_bytes(
        &CompactValue::Json(serde_json::json!([[1, 2], [3]])),
        &mut buf,
    );

    // Assert - tag 正确
    assert_eq!(buf[0], 0x06, "嵌套数组 tag 应为 0x06");
}

/// 嵌套 Json Object 编码
#[test]
fn encode_json_nested_object() {
    // Arrange
    let mut buf = Vec::new();
    let obj = serde_json::json!({"nested": {"key": "value"}});

    // Act
    encode_value_to_bytes(&CompactValue::Json(obj), &mut buf);

    // Assert
    assert_eq!(buf[0], 0x07, "嵌套对象 tag 应为 0x07");
    let count = u32::from_le_bytes(buf[1..5].try_into().unwrap());
    assert_eq!(count, 1, "count 应为 1（一个顶层键）");
}

/// 大 I64 值往返编码应保持一致
#[test]
fn encode_i64_roundtrip_with_compare_works() {
    // Arrange
    let mut buf_a = Vec::new();
    let mut buf_b = Vec::new();

    // Act - 编码两个相邻值
    encode_value_to_bytes(&CompactValue::I64(999_999_999), &mut buf_a);
    encode_value_to_bytes(&CompactValue::I64(999_999_998), &mut buf_b);

    // Assert - 比较编码结果
    let result = compare_encoded(&buf_b, &buf_a); // 小 vs 大
    assert_eq!(result, Some(Ordering::Less), "998 编码应小于 999 编码");
}
