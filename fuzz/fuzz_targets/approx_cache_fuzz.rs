//! Fuzz target: approx 查询缓存行二进制解码
//!
//! `decode_rows_binary` 解码近似查询缓存的行数据（磁盘面）。
//! 畸形输入不 panic；产出行的字段数受输入约束（不得凭空发明字段）。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run approx_cache_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_approx::approx_query_cache::decode_rows_binary;

fuzz_target!(|data: &[u8]| {
    // 基本不变式：不 panic；行为确定性（同输入同输出）
    let rows_a = decode_rows_binary(data);
    let rows_b = decode_rows_binary(data);
    assert_eq!(
        rows_a.len(),
        rows_b.len(),
        "decode_rows_binary 非确定性: 同输入两次解码行数不同"
    );
});
