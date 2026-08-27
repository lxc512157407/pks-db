//! Round 82 Binary Codec 不变量测试（变异杀虫剂）
//!
//! 与之前 round25-81 的 CRUD 包装不同，本文件针对纯函数的**数学契约**
//! 做精确断言，能杀死常见变异（运算符翻转、off-by-one、常量篡改）。
//!
//! 靶子函数：
//! - encode_i64_ordered: 保序契约 a<b ⟺ enc(a)<enc(b)
//! - compare_encoded: 同类型数值比较、异类型 tag 比较、越界安全
//! - eval_filter_binary: 6 个操作符精确语义
//!
//! 铁律 17：精确断言（非 is_ok||is_err 同义反复）
//! 铁律 29 阶段 3：变异攻击

use pks_db::storage::binary_codec::{
    compare_encoded, encode_i64_ordered, encode_value_to_bytes, eval_filter_binary,
};
use pks_db::storage::pks_backend::CompactValue;
use std::cmp::Ordering;

// ==================== encode_i64_ordered 边界精确值 ====================

#[test]
fn encode_i64_min_maps_to_zero() {
    // 契约：i64::MIN → 0x00...00
    assert_eq!(encode_i64_ordered(i64::MIN), 0);
}

#[test]
fn encode_i64_max_maps_to_u64_max() {
    // 契约：i64::MAX → 0xFF...FF
    assert_eq!(encode_i64_ordered(i64::MAX), u64::MAX);
}

#[test]
fn encode_zero_maps_to_high_bit() {
    // 契约：0 → 0x8000_0000_0000_0000
    assert_eq!(encode_i64_ordered(0), 0x8000_0000_0000_0000);
}

#[test]
fn encode_neg_one_maps_below_zero() {
    // -1 < 0 ⟺ enc(-1) < enc(0)
    let e_neg1 = encode_i64_ordered(-1);
    let e_zero = encode_i64_ordered(0);
    assert_eq!(e_neg1, 0x7FFF_FFFF_FFFF_FFFF);
    assert!(
        e_neg1 < e_zero,
        "enc(-1)={} 必须小于 enc(0)={}",
        e_neg1,
        e_zero
    );
}

#[test]
fn encode_is_bijective_roundtrip() {
    // enc 是对 u64 的双射：解码 = enc（自反，因为 XOR 自反）
    for v in [
        i64::MIN,
        -1,
        0,
        1,
        i64::MAX,
        42,
        -42,
        i64::MIN / 2,
        i64::MAX / 2,
    ] {
        let enc = encode_i64_ordered(v);
        // XOR 0x8000... 两次还原
        let dec = (enc ^ 0x8000_0000_0000_0000) as i64;
        assert_eq!(dec, v, "roundtrip 失败: v={}", v);
    }
}

// ==================== encode_i64_ordered 保序不变量（核心杀虫剂）====================

#[test]
fn encode_preserves_order_boundary_pairs() {
    // 所有关键相邻边界对必须保序
    let pairs: Vec<(i64, i64)> = vec![
        (i64::MIN, i64::MIN + 1),
        (-1, 0),
        (0, 1),
        (i64::MAX - 1, i64::MAX),
        (i64::MIN, i64::MAX),
        (-1, 1),
        (i64::MIN, 0),
        (0, i64::MAX),
    ];
    for (a, b) in pairs {
        assert!(a < b, "测试数据错误");
        let ea = encode_i64_ordered(a);
        let eb = encode_i64_ordered(b);
        assert!(
            ea < eb,
            "保序破坏: a={} (< b={}) 但 enc(a)={:x} >= enc(b)={:x}",
            a,
            b,
            ea,
            eb
        );
    }
}

#[test]
fn encode_preserves_order_exhaustive_small_range() {
    // 穷举 [-1000, 1000]，验证全序保序
    let lo: i64 = -1000;
    let hi: i64 = 1000;
    let encoded: Vec<u64> = (lo..=hi).map(encode_i64_ordered).collect();
    // 编码序列必须严格递增
    for w in encoded.windows(2) {
        assert!(
            w[0] < w[1],
            "保序破坏：相邻值 enc 不严格递增 {:x} >= {:x}",
            w[0],
            w[1]
        );
    }
}

#[test]
fn encode_preserves_order_neg_vs_pos() {
    // 负数域全部 < 正数域（这个测试杀死"忘记翻转最高位"的变异）
    let neg_max_encoded = encode_i64_ordered(-1); // 负数中最大的编码
    let pos_min_encoded = encode_i64_ordered(1); // 正数中最小的编码
    assert!(
        neg_max_encoded < pos_min_encoded,
        "负数 enc({:x}) 必须 < 正数 enc({:x})",
        neg_max_encoded,
        pos_min_encoded
    );
}

#[test]
fn encode_order_matches_i64_cmp_random_sample() {
    // 随机抽样大范围 i64，验证 enc 的序 == i64 的序
    // 不用 Rand（变异测试确定性优先），用线性同余生成伪随机
    let mut state: u64 = 0x1234_5678_9abc_def0;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state as i64
    };
    let samples: Vec<i64> = (0..5000).map(|_| next()).collect();
    for w in samples.windows(2) {
        let (a, b) = (w[0], w[1]);
        let ord_i64 = a.cmp(&b);
        let ord_enc = encode_i64_ordered(a).cmp(&encode_i64_ordered(b));
        assert_eq!(
            ord_i64, ord_enc,
            "序不一致: a={} b={} i64={:?} enc={:?}",
            a, b, ord_i64, ord_enc
        );
    }
}

// ==================== encode_value_to_bytes + compare_encoded 端到端保序 ====================

fn enc_str(s: &str) -> Vec<u8> {
    let mut buf = Vec::new();
    encode_value_to_bytes(&CompactValue::String(s.to_string()), &mut buf);
    buf
}

fn enc_i64(i: i64) -> Vec<u8> {
    let mut buf = Vec::new();
    encode_value_to_bytes(&CompactValue::I64(i), &mut buf);
    buf
}

#[test]
fn compare_encoded_i64_preserves_order() {
    let a = enc_i64(-100);
    let b = enc_i64(0);
    let c = enc_i64(100);
    assert_eq!(compare_encoded(&a, &b), Some(Ordering::Less));
    assert_eq!(compare_encoded(&b, &c), Some(Ordering::Less));
    assert_eq!(compare_encoded(&a, &c), Some(Ordering::Less));
    assert_eq!(compare_encoded(&c, &a), Some(Ordering::Greater));
    assert_eq!(compare_encoded(&b, &b), Some(Ordering::Equal));
}

#[test]
fn compare_encoded_string_preserves_lex_order() {
    let a = enc_str("apple");
    let b = enc_str("banana");
    let c = enc_str("cherry");
    assert_eq!(compare_encoded(&a, &b), Some(Ordering::Less));
    assert_eq!(compare_encoded(&b, &c), Some(Ordering::Less));
}

#[test]
fn compare_encoded_different_types_by_tag() {
    // tag: Null=0x00 < Bool=0x01 < I64=0x02 < U64=0x03 < F64=0x04 < String=0x05
    let null_v = {
        let mut b = Vec::new();
        encode_value_to_bytes(&CompactValue::Null, &mut b);
        b
    };
    let i_v = enc_i64(0);
    // Null(0x00) < I64(0x02)
    assert_eq!(compare_encoded(&null_v, &i_v), Some(Ordering::Less));
    assert_eq!(compare_encoded(&i_v, &null_v), Some(Ordering::Greater));
}

#[test]
fn compare_encoded_empty_returns_none_no_panic() {
    let a = enc_i64(0);
    let empty: Vec<u8> = vec![];
    assert_eq!(compare_encoded(&empty, &a), None);
    assert_eq!(compare_encoded(&a, &empty), None);
    assert_eq!(compare_encoded(&Vec::<u8>::new(), &Vec::<u8>::new()), None);
}

#[test]
fn compare_encoded_truncated_numeric_returns_none_no_panic() {
    // 只有 tag 字节，缺少 8 字节载荷 —— 必须返回 None 而非 panic（BugHunt-R2 类缺陷）
    let truncated: Vec<u8> = vec![0x02];
    let full = enc_i64(0);
    assert_eq!(compare_encoded(&truncated, &full), None);
    assert_eq!(compare_encoded(&full, &truncated), None);
}

#[test]
fn compare_encoded_truncated_string_returns_none_no_panic() {
    // String tag 但长度前缀不完整
    let bad: Vec<u8> = vec![0x05, 0x00, 0x00];
    let good = enc_str("x");
    assert_eq!(compare_encoded(&bad, &good), None);
    assert_eq!(compare_encoded(&good, &bad), None);
}

#[test]
fn compare_encoded_string_oversized_len_returns_none_no_panic() {
    // 声明长度远超实际数据 —— 必须不 panic（BugHunt-R2 BUG-5 类）
    let mut liar = vec![0x05u8];
    liar.extend_from_slice(&1_000_000u32.to_le_bytes()); // 声明 100 万字节
    liar.extend_from_slice(b"hi"); // 实际只有 2 字节
    let good = enc_str("hi");
    assert_eq!(compare_encoded(&liar, &good), None);
}

// ==================== eval_filter_binary 操作符精确语义 ====================

#[test]
fn eval_filter_all_six_operators() {
    let field = enc_i64(10);
    let eq = enc_i64(10);
    let lt = enc_i64(5);
    let gt = enc_i64(20);

    // EQ (0)
    assert!(eval_filter_binary(&field, &eq, 0));
    assert!(!eval_filter_binary(&field, &lt, 0));
    assert!(!eval_filter_binary(&field, &gt, 0));
    // NE (1)
    assert!(!eval_filter_binary(&field, &eq, 1));
    assert!(eval_filter_binary(&field, &lt, 1));
    // GT (2): field > filter
    assert!(eval_filter_binary(&field, &lt, 2));
    assert!(!eval_filter_binary(&field, &gt, 2));
    assert!(!eval_filter_binary(&field, &eq, 2));
    // GTE (3)
    assert!(eval_filter_binary(&field, &lt, 3));
    assert!(eval_filter_binary(&field, &eq, 3));
    assert!(!eval_filter_binary(&field, &gt, 3));
    // LT (4)
    assert!(eval_filter_binary(&field, &gt, 4));
    assert!(!eval_filter_binary(&field, &lt, 4));
    // LTE (5)
    assert!(eval_filter_binary(&field, &gt, 5));
    assert!(eval_filter_binary(&field, &eq, 5));
    assert!(!eval_filter_binary(&field, &lt, 5));
}

#[test]
fn eval_filter_unknown_op_returns_false() {
    let field = enc_i64(10);
    let f = enc_i64(10);
    // op 超出 0..=5
    assert!(!eval_filter_binary(&field, &f, 6));
    assert!(!eval_filter_binary(&field, &f, 255));
}

#[test]
fn eval_filter_incomparable_returns_false_not_panic() {
    let i_val = enc_i64(10);
    let _s_val = enc_str("10");
    // 不同类型 compare 返回 Some（按 tag），所以 filter 不会返回 None；
    // 但若构造一个会让 compare 返回 None 的输入（截断），filter 应返回 false
    let truncated: Vec<u8> = vec![0x02];
    assert!(!eval_filter_binary(&i_val, &truncated, 0));
    assert!(!eval_filter_binary(&truncated, &i_val, 0));
}

#[test]
fn eval_filter_negative_vs_positive_ordering() {
    // 杀死"数值比较被 LE 字节字典序污染"的变异
    let neg_field = enc_i64(-1);
    let pos_filter = enc_i64(1);
    // -1 < 1, 所以 field(-1) LT filter(1)
    assert!(eval_filter_binary(&neg_field, &pos_filter, 4), "LT 应成立");
    assert!(
        !eval_filter_binary(&neg_field, &pos_filter, 2),
        "GT 不应成立"
    );
}

// ==================== f64 total-order 编码（直接 vs JSON 路径一致性）====================

fn enc_f64_direct(f: f64) -> Vec<u8> {
    let mut buf = Vec::new();
    encode_value_to_bytes(&CompactValue::F64(f), &mut buf);
    buf
}

fn enc_f64_json(f: f64) -> Vec<u8> {
    let mut buf = Vec::new();
    encode_value_to_bytes(&CompactValue::Json(serde_json::json!(f)), &mut buf);
    buf
}

#[test]
fn direct_f64_total_order_neg_vs_pos() {
    // CompactValue::F64 路径（encoding.rs L122）应正确保序
    let neg = enc_f64_direct(-1.0);
    let pos = enc_f64_direct(1.0);
    assert_eq!(
        compare_encoded(&neg, &pos),
        Some(Ordering::Less),
        "直接 F64 编码: enc(-1.0) 必须 < enc(1.0)"
    );
}

#[test]
fn json_f64_total_order_neg_vs_pos() {
    // encode_json_value 的 f64 路径（encoding.rs L172）疑似缺 | (1<<63)，
    // 正数未翻转符号位 → 负数与正数最高位都为 0 → total order 破坏
    let neg = enc_f64_json(-1.0);
    let pos = enc_f64_json(1.0);
    assert_eq!(
        compare_encoded(&neg, &pos),
        Some(Ordering::Less),
        "JSON f64 total order 破坏: enc(-1.0) 应 < enc(1.0)"
    );
}

#[test]
fn f64_direct_and_json_paths_agree() {
    // 同一 f64 经两条路径编码后，compare 结果必须一致（保序契约）
    for &v in &[-100.5_f64, -1.0, 0.0, 1.0, 100.5] {
        let direct = enc_f64_direct(v);
        let json = enc_f64_json(v);
        // 与 0 比较
        let zero_d = enc_f64_direct(0.0);
        let zero_j = enc_f64_json(0.0);
        let ord_d = compare_encoded(&direct, &zero_d);
        let ord_j = compare_encoded(&json, &zero_j);
        assert_eq!(
            ord_d, ord_j,
            "f64={} 两路径序不一致: direct={:?} json={:?}",
            v, ord_d, ord_j
        );
    }
}
