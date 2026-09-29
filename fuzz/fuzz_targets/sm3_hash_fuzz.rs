//! Fuzz target: SM3 哈希
//!
//! 对任意输入：
//! - 永不 panic；
//! - 输出恒为 32 字节；
//! - 确定性（同输入必须同输出）；
//! - 流式 update/finalize 与一次性 hash 必须一致。
//!
//! 需要 crypto-gm feature（fuzz/Cargo.toml 已启用）：
//!   cargo +nightly fuzz run sm3_hash_fuzz -- -runs=100000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_crypto::crypto::sm3::Sm3Hash;

fuzz_target!(|data: &[u8]| {
    let h1 = Sm3Hash::hash(data);
    let h2 = Sm3Hash::hash(data);
    assert_eq!(h1, h2, "SM3 必须确定性：同输入同输出");
    assert_eq!(h1.len(), 32, "SM3 输出必须 32 字节");

    let mut s = Sm3Hash::new();
    s.update(data);
    let h3 = s.finalize();
    assert_eq!(h1, h3, "SM3 流式 update/finalize 必须与一次性 hash 一致");
});
