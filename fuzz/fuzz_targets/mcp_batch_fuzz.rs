//! Fuzz target: MCP JSON-RPC 批量帧信封（pks-mcp /dsqp batch）
//!
//! 模糊测试 `handle_batch` 的信封契约：任意文本 → 输出形状二分（error 对象
//! 或响应数组），错误码限定 {-32700 解析错, -32600 空批, -32603 超上限}；
//! 响应数组长度 ≤ MAX_BATCH_COUNT（批量耗尽防护）。
//! 业务分派经 `McpServer::call_dsqp`（内存库单例），任意 DSQP 操作不 panic。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run mcp_batch_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_mcp::http::{handle_batch, MAX_BATCH_COUNT};
use std::sync::OnceLock;

/// JSON 深度预检（与 filter_parse_fuzz 同款）：防 serde_json 递归爆栈
const MAX_JSON_DEPTH_PRECHECK: usize = 512;

fn precheck_json_depth(data: &[u8]) -> Result<(), ()> {
    let mut depth = 0usize;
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
                if depth > MAX_JSON_DEPTH_PRECHECK {
                    return Err(());
                }
            }
            b'}' | b']' if !in_string => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    Ok(())
}

/// 内存库 McpServer 单例（handle_batch 只读信封 + call_dsqp 业务分派；
/// 迭代间共享库状态不影响信封契约断言）
fn server() -> &'static pks_mcp::mcp::McpServer {
    static SERVER: OnceLock<pks_mcp::mcp::McpServer> = OnceLock::new();
    SERVER.get_or_init(|| {
        let db = pks_mcp::engine::PksDb::open_memory().expect("open_memory");
        pks_mcp::mcp::McpServer::new(db)
    })
}

fuzz_target!(|data: &[u8]| {
    if precheck_json_depth(data).is_err() {
        return;
    }
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };

    let out = handle_batch(text, server());

    // 信封契约：输出二分——error 对象（限定三码）或响应数组
    if let Some(arr) = out.as_array() {
        assert!(
            arr.len() <= MAX_BATCH_COUNT,
            "响应数组不得超过批量上限: {}",
            arr.len()
        );
    } else {
        let code = out["error"]["code"].as_i64();
        assert!(
            matches!(code, Some(-32700) | Some(-32600) | Some(-32603)),
            "信封错误码必须限定三码，实际: {out}"
        );
    }
});
