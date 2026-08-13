//! Fuzz target: PAX 列存块二进制解码
//!
//! 模糊测试 `read_pax_block_from_slice` 的解码路径。
//! 目标：发现 malformed PAX 块导致的 panic / OOB / OOM。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run pax_block_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_db::storage::pax_backend::utils::read_pax_block_from_slice;

fuzz_target!(|data: &[u8]| {
    // 尝试用不同列数解码——列数是外部元数据，fuzz 验证各种组合不 panic
    for num_columns in [1usize, 2, 4, 8, 16] {
        let _ = read_pax_block_from_slice(data, num_columns);
    }
});
