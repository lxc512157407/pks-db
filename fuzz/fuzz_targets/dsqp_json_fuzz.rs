//! Fuzz target: DSQP JSON 反序列化
//!
//! 模糊测试 `DsqpRequest` 和 `DsqpResponse` 的 JSON 反序列化路径。
//! 目标：发现 malformed JSON 导致的 panic / OOM / 挂起。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run dsqp_json_fuzz -- -runs=10000
//!
//! 非 libFuzzer 环境用 proptest 替代：
//!   cargo test --test fuzz_no_libfuzzer

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_db::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};

fuzz_target!(|data: &[u8]| {
    // 尝试把任意字节流当 JSON 反序列化——必须不 panic
    if let Ok(s) = std::str::from_utf8(data) {
        // DsqpRequest 反序列化
        let _: Result<DsqpRequest, _> = serde_json::from_str(s);
        // DsqpResponse 反序列化
        let _: Result<DsqpResponse, _> = serde_json::from_str(s);
        // DsqpOperation FromStr
        let _: Result<DsqpOperation, _> = s.parse();
    }
});
