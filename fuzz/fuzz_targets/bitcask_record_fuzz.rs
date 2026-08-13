//! Fuzz target: bitcask 记录二进制解码
//!
//! 模糊测试 `decode_record` 的解码路径。
//! 目标：发现 malformed bitcask 记录导致的 panic / OOB / 无限循环。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run bitcask_record_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_db::storage::bitcask::format::decode_record;

fuzz_target!(|data: &[u8]| {
    // 把任意字节流当 bitcask 记录解码——必须不 panic
    let _ = decode_record(data);
});
