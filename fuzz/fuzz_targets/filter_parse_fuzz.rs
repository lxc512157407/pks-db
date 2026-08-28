//! Fuzz target: 过滤表达式解析
//!
//! 模糊测试 `parse_filter` 对任意 JSON Value 的解析路径。
//! 目标：验证深度限制、$in/$all 大小上限、$regex 编译保护等守卫在 fuzz 下不 panic。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run filter_parse_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // 先尝试把 fuzz 字节解析为 JSON，再喂给 parse_filter
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(data) {
        // parse_filter 不会返回 Err（降级为 Eq(Null)），但必须不 panic
        let _ = pks_common::protocol_types::filter::parse_filter("fuzz_key", &v);
    }
});
