//! Fuzz target: graph AI 嵌入响应解析（4 厂商格式）
//!
//! `parse_cohere/parse_ollama/parse_data_embedding/parse_tongyi` 消费
//! 外部 AI 服务的 JSON 响应（网络面：第三方返回什么都无法控制）。
//! 畸形/恶意响应不得 panic；解析成功 ⇒ 向量元素必须有限（NaN/Inf 即 bug，
//! 会污染向量索引的距离计算）。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run graph_embedding_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_graph::plugin::embedding_impl::response_parse::{
    parse_cohere, parse_data_embedding, parse_ollama, parse_tongyi,
};

fuzz_target!(|data: &[u8]| {
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(data) {
        for (vendor, result) in [
            ("cohere", parse_cohere(&v)),
            ("ollama", parse_ollama(&v)),
            ("data_embedding", parse_data_embedding(&v)),
            ("tongyi", parse_tongyi(&v)),
        ] {
            if let Ok(vec) = result {
                // 不变式：嵌入向量元素必须有限——NaN/Inf 会污染距离计算
                for (i, x) in vec.iter().enumerate() {
                    assert!(
                        x.is_finite(),
                        "{vendor} 嵌入向量第 {i} 个元素非有限值: {x}"
                    );
                }
            }
        }
    }
});
