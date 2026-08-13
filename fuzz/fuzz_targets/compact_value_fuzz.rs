//! Fuzz target: CompactValue 二进制编解码
//!
//! 模糊测试 `decode_value_from_bytes` 的解码路径。
//! 目标：发现 tag-based 编解码器在畸形输入下的 panic / OOB / 栈溢出。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run compact_value_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_db::storage::binary_codec::decode_value_from_bytes;

fuzz_target!(|data: &[u8]| {
    // 单个值解码——必须不 panic
    let _ = decode_value_from_bytes(data);

    // 批量流式解码：从 offset 0 开始逐值跳过
    let mut pos = 0usize;
    let mut count = 0u32;
    while pos < data.len() {
        count += 1;
        if count > 1000 {
            break; // 疑似死循环，退出
        }
        match decode_value_from_bytes(&data[pos..]) {
            Some((_, consumed)) => {
                if consumed == 0 {
                    break;
                }
                pos += consumed;
            }
            None => break,
        }
    }
});
