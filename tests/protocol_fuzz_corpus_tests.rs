//! protocol 模块对抗性语料库测试（铁律 29 阶段 4 等价物）
//!
//! 背景：cargo-fuzz 在 Windows MSVC 下因 libfuzzer-sys 的 sancov 覆盖率符号
//! （`__stop___sancov_pcs` / `__sanitizer_cov_pcs_init`）链接失败而无法运行，
//! 这是平台工具链限制，非代码缺陷（详见 docs/TECH_DEBT_DISCUSSION.md）。
//!
//! 本测试复用 fuzz/fuzz_targets/protocol_{filter,validate}.rs 的同等逻辑，
//! 但用一个手工构造的对抗性语料库驱动（而非 libfuzzer 运行时），
//! 在 stable toolchain + Windows CI 下达成阶段 4 的核心目标：
//! **验证 protocol 解析器/校验器对任意输入（含畸形/极端 JSON）不 panic**。

use pks_db::protocol::filter::{parse_filter, parse_update_operation};
use pks_db::protocol::validate::validate_request_default;
use serde_json::Value;

/// 对单个字节输入执行 fuzz harness 等价逻辑，返回是否发生 panic。
fn exercise_filter_harness(data: &[u8]) -> bool {
    if let Ok(json) = serde_json::from_slice::<Value>(data) {
        let key = match &json {
            Value::Object(map) => map
                .keys()
                .next()
                .map(String::as_str)
                .unwrap_or("fuzz_field"),
            _ => "fuzz_field",
        };
        // 与 fuzz_targets/protocol_filter.rs 完全一致
        std::panic::catch_unwind(|| {
            let _ = parse_filter(key, &json);
            let _ = parse_update_operation(&json);
        })
        .is_ok()
    } else {
        true // 非法 JSON 直接跳过，视为通过
    }
}

/// 对单个字节输入执行 validate harness 等价逻辑，返回是否发生 panic。
fn exercise_validate_harness(data: &[u8]) -> bool {
    if let Ok(req) =
        serde_json::from_slice::<pks_db::protocol::request::DsqpRequest>(data)
    {
        std::panic::catch_unwind(|| {
            let _ = validate_request_default(&req);
        })
        .is_ok()
    } else {
        true
    }
}

/// 生成对抗性语料库：覆盖畸形、极端、边界 JSON 与随机字节。
fn adversarial_corpus() -> Vec<Vec<u8>> {
    let mut corpus: Vec<Vec<u8>> = Vec::new();

    // 空与极简
    corpus.push(b"".to_vec());
    corpus.push(b" ".to_vec());
    corpus.push(b"{}".to_vec());
    corpus.push(b"[]".to_vec());
    corpus.push(b"null".to_vec());
    corpus.push(b"\"\"".to_vec());
    corpus.push(b"0".to_vec());

    // 数值边界
    corpus.push(b"18446744073709551615".to_vec()); // u64::MAX
    corpus.push(b"-9223372036854775808".to_vec()); // i64::MIN
    corpus.push(b"1e308".to_vec());
    corpus.push(b"1.7976931348623157e308".to_vec()); // f64::MAX
    corpus.push(b"5e-324".to_vec()); // f64 最小正
    corpus.push(b"NaN".to_vec()); // 非 JSON 合法但试
    corpus.push(b"Infinity".to_vec());

    // 典型 filter/update 结构
    corpus.push(br#"{"$eq": 1}"#.to_vec());
    corpus.push(br#"{"$gt": 0}"#.to_vec());
    corpus.push(br#"{"$in": [1,2,3]}"#.to_vec());
    corpus.push(br#"{"$and": [{"$eq": 1}]}"#.to_vec());
    corpus.push(br#"{"$set": {"a": 1}}"#.to_vec());
    corpus.push(br#"{"$inc": 5}"#.to_vec());
    corpus.push(br#"{"$unknown_op": {}}"#.to_vec());

    // 深度嵌套（栈压力）
    let deep: String = "[".repeat(500) + &"]".repeat(500);
    corpus.push(deep.into_bytes());
    let deep_obj: String = "{\"a\":".repeat(200) + "1" + &"}".repeat(200);
    corpus.push(deep_obj.into_bytes());

    // 大数组
    let big_arr = format!("[{}]", "0,".repeat(10_000).trim_end_matches(','));
    corpus.push(big_arr.into_bytes());

    // Unicode 边界
    corpus.push(b"\"\x00\"".to_vec()); // 嵌入 NUL
    corpus.push("\"\\u0000\"".as_bytes().to_vec());
    corpus.push("\"\u{10FFFF}\"".as_bytes().to_vec()); // 合法最高码点
    corpus.push(b"\"\xc3\x28\"".to_vec()); // 非法 UTF-8

    // 截断 / 畸形 JSON
    corpus.push(br#"{"key""#.to_vec());
    corpus.push(br#"{"key":"val"#.to_vec());
    corpus.push(br#"[1,2,"#.to_vec());
    corpus.push(b"\xff\xfe".to_vec()); // BOM 反序
    corpus.push(b"\xef\xbb\xbf{}".to_vec()); // UTF-8 BOM

    // 随机字节（伪随机确定性种子）
    let mut state: u64 = 0xDEAD_BEEF_CAFE_BABE;
    for _ in 0..16 {
        let mut buf = Vec::with_capacity(64);
        for _ in 0..64 {
            // xorshift64*
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            buf.push((state & 0xFF) as u8);
        }
        corpus.push(buf);
    }

    corpus
}

/// 对抗性语料库喂给 filter 解析器，断言全部不 panic。
#[test]
fn protocol_filter_fuzz_corpus_never_panics() {
    for (i, input) in adversarial_corpus().iter().enumerate() {
        assert!(
            exercise_filter_harness(input),
            "parse_filter/parse_update_operation 在语料 #{i} 上发生 panic；输入字节(前32)：{:?}",
            &input[..input.len().min(32)]
        );
    }
}

/// 对抗性语料库喂给 validate 校验器，断言全部不 panic。
#[test]
fn protocol_validate_fuzz_corpus_never_panics() {
    for (i, input) in adversarial_corpus().iter().enumerate() {
        assert!(
            exercise_validate_harness(input),
            "validate_request_default 在语料 #{i} 上发生 panic；输入字节(前32)：{:?}",
            &input[..input.len().min(32)]
        );
    }
}
