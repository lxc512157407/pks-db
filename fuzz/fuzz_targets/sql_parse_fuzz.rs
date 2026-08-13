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

fuzz_target!(|data: &[u8]| {
    if let Ok(s) = std::str::from_utf8(data) {
        // parse_sql 返回 Result<Vec<Statement>, String>，不应 panic
        let _ = pks_db::sql_compat::parser::parse_sql(s);
    }
});
