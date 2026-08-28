//! Fuzz target: SM9 主密钥二进制解码
//!
//! 模糊测试 `Sm9MasterKey::from_private_key` 对任意字节流的解码路径。
//! 目标：验证长度/零值/范围守卫在 fuzz 下不 panic，G2 标量乘法路径不 OOB。
//!
//! 需要 `crypto-gm` feature（fuzz/Cargo.toml 已启用）：
//!   cargo +nightly fuzz run sm9_key_fuzz -- -runs=10000
//!
//! 非 libFuzzer 环境用 proptest 替代：
//!   cargo test --test fuzz_no_libfuzzer fuzz_sm9

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // from_private_key 应拒绝所有畸形输入（空、过短、全零、≥曲线阶），不 panic
    let _ = pks_crypto::crypto::Sm9MasterKey::from_private_key(data);
});
