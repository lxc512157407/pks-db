//! Fuzz target: 过滤表达式解析
//!
//! 模糊测试 `parse_filter` 对任意 JSON Value 的解析路径。
//! 目标：验证深度限制、$in/$all 大小上限、$regex 编译保护等守卫在 fuzz 下不 panic。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run filter_parse_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;

/// JSON 深度预检：非递归扫描，防止 serde_json 递归爆栈
/// 2026-09-17: fuzz 发现深度 >~1000 时 serde_json 栈溢出
/// 方案：手动栈模拟，线性扫描，超限直接返回 Err
const MAX_JSON_DEPTH_PRECHECK: usize = 512;

fn precheck_json_depth(data: &[u8]) -> Result<(), ()> {
    let mut depth = 0usize;
    let mut max_depth = 0usize;
    let mut in_string = false;
    let mut escape_next = false;

    for &b in data {
        if escape_next {
            escape_next = false;
            continue;
        }
        match b {
            b'\\' if in_string => escape_next = true,
            b'"' => in_string = !in_string,
            b'{' | b'[' if !in_string => {
                depth += 1;
                max_depth = max_depth.max(depth);
                if depth > MAX_JSON_DEPTH_PRECHECK {
                    return Err(());
                }
            }
            b'}' | b']' if !in_string => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    Ok(())
}

fuzz_target!(|data: &[u8]| {
    // 2026-09-17 深度预检：非递归扫描，超限直接跳过
    if precheck_json_depth(data).is_err() {
        return;
    }
    // 先尝试把 fuzz 字节解析为 JSON，再喂给 parse_filter
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(data) {
        // parse_filter 不会返回 Err（降级为 Eq(Null)），但必须不 panic
        let _ = pks_common::protocol_types::filter::parse_filter("fuzz_key", &v);
    }
});
