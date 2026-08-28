//! Fuzz target: 加密记录解码（secure_record::codec::decode_record）。
//!
//! 与 bitcask_record_fuzz（明文 record）互补：SecureRecord 是加密帧
//! （magic + 版本 + IV + 密文），解码面 = 密钥协商前的边界。
//! 畸形输入不得 panic；None 是合法拒绝结果。
//!
//! 运行：cargo +nightly fuzz run secure_record_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_bitcask::secure_record::decode_record;

fuzz_target!(|data: &[u8]| {
    // 畸形/伪造密文不 panic；None（拒绝）或 Ok 均为合法结果
    let _ = decode_record(data);
});
