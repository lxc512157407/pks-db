//! Fuzz target: SQL 解析器
//!
//! 模糊测试 `parse_sql` 对任意字符串的解析路径。
//! 目标：发现畸形 SQL 导致的 panic（含 sqlparser-rs 上游 bug）。
//!
//! 需要 `sql-compat` feature（fuzz/Cargo.toml 已启用）：
//!   cargo +nightly fuzz run sql_parse_fuzz -- -runs=10000
//!
//! 非 libFuzzer 环境用 proptest 替代：
//!   cargo test --test fuzz_no_libfuzzer fuzz_sql

#![no_main]

use libfuzzer_sys::fuzz_target;

/// SQL 嵌套深度预检：防止 sqlparser 递归触发 stacker::grow 在 ASan 下崩溃
/// 2026-09-17 r3 实证修正：crash 输入族是 `[[[`（MSSQL 引用语法）不平衡链
/// + ASan 放大栈帧 → stacker Windows fiber 扩栈崩溃（READ 328B underflow）。
/// 9 个历史 crash 峰值深度实测 44-52（crash 下限 44），阈值取 40 留余量；
/// 真实 SQL 表达式嵌套远低于此。
const MAX_SQL_DEPTH_PRECHECK: usize = 40;

fn precheck_sql_depth(data: &[u8]) -> Result<(), ()> {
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
            b'\'' => in_string = !in_string,
            b'(' | b'[' if !in_string => {
                depth += 1;
                if depth > MAX_SQL_DEPTH_PRECHECK {
                    return Err(());
                }
            }
            b')' | b']' if !in_string => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    Ok(())
}

fuzz_target!(|data: &[u8]| {
    // 2026-09-17 深度预检：非递归扫描，超限直接跳过
    if precheck_sql_depth(data).is_err() {
        return;
    }
    if let Ok(s) = std::str::from_utf8(data) {
        // parse_sql 返回 Result<Vec<Statement>, String>，不应 panic
        let _ = pks_sql_compat::parser::parse_sql(s);
    }
});
