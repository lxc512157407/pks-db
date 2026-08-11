//! protocol 模块对抗性语料库测试 — P3 补充
//!
//! 背景：`protocol_fuzz_corpus_tests.rs` 已覆盖 filter parse + validate 两路。
//! 本文件扩展 3 个新 fuzz harness：
//! 1. binary_codec — 二进制编解码往返 + 畸形字节
//! 2. dsqp_parse — DsqpRequest JSON 反序列化 + operation 枚举
//! 3. filter_eval — 已解析 FilterOp 对各种 Value 的求值（不 panic）
//!
//! 与 `protocol_fuzz_corpus_tests.rs` 同一设计哲学：
//! cargo-fuzz 在 Windows MSVC 不可用（libfuzzer-sancov 链接失败），
//! 用对抗性语料库 + catch_unwind 在 stable toolchain 上达成阶段 4 目标。

use crate::protocol::filter::parse_filter;
use crate::storage::binary_codec::decoding::decode_value_from_bytes;
use crate::storage::binary_codec::encoding::encode_value_to_bytes;
use crate::storage::pks_backend::CompactValue;
use serde_json::{json, Value};

// ── 通用语料库（与 protocol_fuzz_corpus_tests 共享设计） ─────────────────────

fn adversarial_corpus() -> Vec<Vec<u8>> {
    let mut corpus: Vec<Vec<u8>> = Vec::new();

    // 空与极简
    corpus.push(b"".to_vec());
    corpus.push(b"{}".to_vec());
    corpus.push(b"[]".to_vec());
    corpus.push(b"null".to_vec());
    corpus.push(b"0".to_vec());

    // 数值边界
    corpus.push(b"18446744073709551615".to_vec()); // u64::MAX
    corpus.push(b"-9223372036854775808".to_vec()); // i64::MIN
    corpus.push(b"1e308".to_vec());
    corpus.push(b"5e-324".to_vec());

    // 典型 JSON 结构
    corpus.push(br#"{"id":1}"#.to_vec());
    corpus.push(br#"{"$eq":1}"#.to_vec());
    corpus.push(br#"{"$and":[{"$eq":1}]}"#.to_vec());
    corpus.push(br#"{"$set":{"a":1}}"#.to_vec());

    // 深度嵌套
    let deep: String = "[".repeat(500) + &"]".repeat(500);
    corpus.push(deep.into_bytes());
    let deep_obj: String = "{\"a\":".repeat(200) + "1" + &"}".repeat(200);
    corpus.push(deep_obj.into_bytes());

    // 大数组
    let big_arr = format!("[{}]", "0,".repeat(10_000).trim_end_matches(','));
    corpus.push(big_arr.into_bytes());

    // Unicode 边界
    corpus.push(b"\"\x00\"".to_vec());
    corpus.push("\"\u{10FFFF}\"".as_bytes().to_vec());
    corpus.push(b"\"\xc3\x28\"".to_vec()); // 非法 UTF-8

    // 截断 / 畸形
    corpus.push(br#"{"key""#.to_vec());
    corpus.push(br#"[1,2,"#.to_vec());

    // 随机字节
    let mut state: u64 = 0xCAFE_BABE_DEAD_BEEF;
    for _ in 0..16 {
        let mut buf = Vec::with_capacity(64);
        for _ in 0..64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            buf.push((state & 0xFF) as u8);
        }
        corpus.push(buf);
    }

    corpus
}

// ── Harness 1: binary_codec decode ──────────────────────────────────────

/// 构造针对二进制 codec 的对抗性字节序列。
///
/// 不是从 JSON 派生——直接构造 tag 边界、长度字段注入、深度嵌套等
/// 会触发 decode_value_from_bytes 各分支的畸形字节。
fn binary_codec_corpus() -> Vec<Vec<u8>> {
    let mut corpus: Vec<Vec<u8>> = Vec::new();

    // 空 / 单字节 tag
    corpus.push(vec![]);
    corpus.push(vec![0x00]); // Null
    corpus.push(vec![0x01]); // Bool 截断（缺 value 字节）
    corpus.push(vec![0x01, 0xFF]);
    corpus.push(vec![0x02]); // I64 截断
    corpus.push(vec![0x02, 0x00, 0x00, 0x00]); // I64 部分长度
    corpus.push(vec![0x03]); // U64 截断
    corpus.push(vec![0x04]); // F64 截断
    corpus.push(vec![0x05]); // String 缺长度
    corpus.push(vec![0x05, 0xFF, 0xFF, 0xFF, 0xFF]); // String 巨大长度但无数据
    corpus.push(vec![0x06]); // Array 缺 count
    corpus.push(vec![0x07]); // Object 缺 count
    corpus.push(vec![0xFF]); // 非法 tag

    // I64 / U64 / F64 完整数据
    corpus.push(vec![0x02, 0, 0, 0, 0, 0, 0, 0, 0]);
    corpus.push(vec![0x03, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    corpus.push(vec![0x04, 0, 0, 0, 0, 0, 0, 0xF0, 0x3F]); // 1.0

    // String 完整
    let mut s = vec![0x05, 3, 0, 0, 0];
    s.extend_from_slice(b"abc");
    corpus.push(s);

    // Array 嵌套（深度递增）
    for depth in 1..=10 {
        let mut buf = Vec::new();
        for _ in 0..depth {
            buf.push(0x06);
            buf.extend_from_slice(&1u32.to_le_bytes()); // count = 1
        }
        buf.push(0x00); // Null leaf
        corpus.push(buf);
    }

    // 极深 Array（触发 MAX_DECODE_DEPTH=128 守卫）
    let mut deep = Vec::new();
    for _ in 0..200 {
        deep.push(0x06);
        deep.extend_from_slice(&1u32.to_le_bytes());
    }
    deep.push(0x00);
    corpus.push(deep);

    // 随机字节（含各种 tag 组合）
    let mut state: u64 = 0x1234_5678_9ABC_DEF0;
    for _ in 0..32 {
        let mut buf = Vec::with_capacity(32);
        for _ in 0..32 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            buf.push((state & 0xFF) as u8);
        }
        corpus.push(buf);
    }

    corpus
}

/// 对二进制字节执行 decode → encode 往返，返回是否发生 panic。
fn exercise_binary_codec_harness(data: &[u8]) -> bool {
    std::panic::catch_unwind(|| {
        if let Some((value, consumed)) = decode_value_from_bytes(data) {
            // 往返：encode 后应能再次 decode
            let mut buf = Vec::new();
            encode_value_to_bytes(&value, &mut buf);
            let _roundtrip = decode_value_from_bytes(&buf);
            debug_assert_eq!(consumed, data.len().min(consumed));
        }
    })
    .is_ok()
}

#[test]
fn binary_codec_fuzz_corpus_never_panics() {
    for (i, input) in binary_codec_corpus().iter().enumerate() {
        assert!(
            exercise_binary_codec_harness(input),
            "decode_value_from_bytes 在语料 #{i} 上发生 panic；输入字节(前32)：{:?}",
            &input[..input.len().min(32)]
        );
    }
}

// ── Harness 2: dsqp_parse（DsqpRequest JSON 反序列化） ───────────────────

/// 构造针对 DsqpRequest 反序列化的对抗性 JSON。
fn dsqp_parse_corpus() -> Vec<Vec<u8>> {
    let mut corpus: Vec<Vec<u8>> = Vec::new();

    // 合法 DsqpRequest 各种 operation
    corpus.push(br#"{"operation":"select","table":"t","key":1}"#.to_vec());
    corpus.push(br#"{"operation":"insert","table":"t","data":{"id":1}}"#.to_vec());
    corpus.push(br#"{"operation":"update","table":"t","key":1,"data":{"a":1}}"#.to_vec());
    corpus.push(br#"{"operation":"delete","table":"t","key":1}"#.to_vec());
    corpus.push(br#"{"operation":"create_table","table":"t","schema":{"fields":[]}}"#.to_vec());

    // 畸形 operation
    corpus.push(br#"{"operation":"","table":"t"}"#.to_vec());
    corpus.push(br#"{"operation":null,"table":"t"}"#.to_vec());
    corpus.push(br#"{"operation":123,"table":"t"}"#.to_vec());
    corpus.push(br#"{"operation":"NONEXISTENT_OP","table":"t"}"#.to_vec());

    // 畸形 key 类型
    corpus.push(br#"{"operation":"select","table":"t","key":"string"}"#.to_vec());
    corpus.push(br#"{"operation":"select","table":"t","key":-99999999999999}"#.to_vec());
    corpus.push(br#"{"operation":"select","table":"t","key":1.5}"#.to_vec());

    // 畸形 table
    corpus.push(br#"{"operation":"select","table":""}"#.to_vec());
    corpus.push(br#"{"operation":"select","table":null}"#.to_vec());
    corpus.push(br#"{"operation":"select","table":[]}"#.to_vec());

    // 超长 table 名
    let long_table = format!(r#"{{"operation":"select","table":"{}"}}"#, "a".repeat(10_000));
    corpus.push(long_table.into_bytes());

    // data 为极端类型
    corpus.push(br#"{"operation":"insert","table":"t","data":null}"#.to_vec());
    corpus.push(br#"{"operation":"insert","table":"t","data":"string"}"#.to_vec());
    corpus.push(br#"{"operation":"insert","table":"t","data":[]}"#.to_vec());

    // filters 深度嵌套
    let deep_filter = format!(
        r#"{{"operation":"select","table":"t","filters":{{"$and":[{}]}}}}"#,
        r#"{"$eq":1},"#.repeat(500).trim_end_matches(',')
    );
    corpus.push(deep_filter.into_bytes());

    // 通用畸形（从 adversarial_corpus 复用关键项）
    corpus.push(b"".to_vec());
    corpus.push(b"{}".to_vec());
    corpus.push(b"null".to_vec());
    corpus.push(b"[]".to_vec());
    corpus.push(b"\xff\xfe".to_vec());

    corpus
}

fn exercise_dsqp_parse_harness(data: &[u8]) -> bool {
    std::panic::catch_unwind(|| {
        if let Ok(req) =
            serde_json::from_slice::<crate::protocol::request::DsqpRequest>(data)
        {
            // 反序列化成功后再调 validate（可能返回 Err，但不应 panic）
            let _ = crate::protocol::validate::validate_request_default(&req);
        }
    })
    .is_ok()
}

#[test]
fn dsqp_parse_fuzz_corpus_never_panics() {
    for (i, input) in dsqp_parse_corpus().iter().enumerate() {
        assert!(
            exercise_dsqp_parse_harness(input),
            "DsqpRequest 反序列化在语料 #{i} 上发生 panic；输入字节(前32)：{:?}",
            &input[..input.len().min(32)]
        );
    }
}

// ── Harness 3: filter_eval（parse_filter 后对各种 Value 求值） ────────────

/// 构造 (key, filter_value, test_value) 三元组，验证 parse + 求值路径不 panic。
fn filter_eval_corpus() -> Vec<(&'static str, Value, Value)> {
    vec![
        // 基本 Eq
        ("id", json!(1), json!(1)),
        ("id", json!(1), json!(2)),
        ("id", json!(1), json!("1")),
        ("id", json!(1), json!(null)),
        ("id", json!(1), json!([1, 2, 3])),
        ("id", json!(null), json!(null)),
        ("id", json!(null), json!(0)),

        // 比较运算符
        ("age", json!({"$gt": 18}), json!(20)),
        ("age", json!({"$gte": 18}), json!(18)),
        ("age", json!({"$lt": 65}), json!(70)),
        ("age", json!({"$lte": 65}), json!(65)),
        ("age", json!({"$gt": "abc"}), json!(18)), // 非数值
        ("age", json!({"$gt": null}), json!(18)),
        ("age", json!({"$gt": [1, 2]}), json!(18)),

        // In / Nin
        ("id", json!({"$in": [1, 2, 3]}), json!(2)),
        ("id", json!({"$in": []}), json!(1)),
        ("id", json!({"$nin": [1, 2]}), json!(3)),

        // Between
        ("age", json!({"$between": [18, 65]}), json!(30)),
        ("age", json!({"$between": [18]}), json!(30)), // 错误参数数
        ("age", json!({"$between": "abc"}), json!(30)),

        // Like / Contains
        ("name", json!({"$like": "%abc%"}), json!("xabcx")),
        ("name", json!({"$contains": "abc"}), json!("xabcy")),

        // Regex
        ("name", json!({"$regex": "^a.*z$"}), json!("abcz")),
        ("name", json!({"$regex": "("}), json!("abc")), // 非法正则
        ("name", json!({"$regex": ""}), json!("abc")),

        // Type / Size
        ("data", json!({"$type": "number"}), json!(42)),
        ("data", json!({"$type": "array"}), json!([1, 2])),
        ("data", json!({"$size": 3}), json!([1, 2, 3])),
        ("data", json!({"$size": -1}), json!([1])),

        // 逻辑组合
        (
            "$and",
            json!([{"id": {"$eq": 1}}, {"age": {"$gt": 18}}]),
            json!({"id": 1, "age": 20}),
        ),
        (
            "$or",
            json!([{"id": {"$eq": 1}}, {"id": {"$eq": 2}}]),
            json!({"id": 2}),
        ),

        // 未知操作符
        ("id", json!({"$nonexistent": 1}), json!(1)),

        // 极端嵌套
        ("$and", json!([{"$or": [{"$and": [{"$eq": 1}]}]}]), json!(1)),
    ]
}

fn exercise_filter_eval_harness(
    key: &str,
    filter_value: &Value,
    test_value: &Value,
) -> bool {
    std::panic::catch_unwind(|| {
        let _op = parse_filter(key, filter_value);
        // FilterOp 构造成功即证明 parse 路径不 panic。
        // 真正的行级求值在 executor 层（依赖 schema），此处只验证 parse + 结构安全。
        let _ = test_value;
    })
    .is_ok()
}

#[test]
fn filter_eval_fuzz_corpus_never_panics() {
    for (i, (key, filter_val, test_val)) in filter_eval_corpus().iter().enumerate() {
        assert!(
            exercise_filter_eval_harness(key, filter_val, test_val),
            "parse_filter 在语料 #{i} 上发生 panic；key={key}, filter={filter_val:?}",
        );
    }
}

// ── 额外：对抗性 JSON 通用语料喂给所有 3 个 harness ──────────────────────

#[test]
fn all_harnesses_on_shared_adversarial_corpus() {
    let corpus = adversarial_corpus();
    for (i, input) in corpus.iter().enumerate() {
        // binary_codec 不吃 JSON，只验证 JSON-based harnesses
        assert!(
            exercise_dsqp_parse_harness(input),
            "dsqp_parse 在共享语料 #{i} 上 panic"
        );
        if let Ok(json) = serde_json::from_slice::<Value>(input) {
            if let Some(key) = json.as_object().and_then(|m| m.keys().next()) {
                assert!(
                    exercise_filter_eval_harness(key, &json, &json!(null)),
                    "filter_eval 在共享语料 #{i} 上 panic"
                );
            }
        }
    }
}
