//! Fuzz target: WAL 二进制格式解码
//!
//! 模糊测试 `WalReader::from_bytes` 的解码路径。
//! 目标：发现 malformed WAL 帧导致的 panic / OOB / 无限循环。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run wal_decode_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_db::storage::wal::reader::WalReader;

fuzz_target!(|data: &[u8]| {
    // 把任意字节流当 WAL 文件解码——必须不 panic
    // 每条 entry 要么成功解析，要么返回 Err，不能 panic
    for entry in WalReader::from_bytes(data.to_vec()) {
        match entry {
            Ok(_) => {}
            Err(_) => {}
        }
    }
});
