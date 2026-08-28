//! Fuzz target: bitcask 行数据解码（vlog 引用 + Row 反序列化）
//!
//! 与 bitcask_record_fuzz（record 头解码）互补，覆盖行数据面：
//! 1. `VLogRef::decode`——vlog 内联引用（10 字节定长，畸形输入不 panic；
//!    decode→encode 往返不变式）
//! 2. `deserialize_row_json`——JSON 行格式（历史数据）
//! 3. `decode_self_describing_payload`——自描述 payload（带类型 tag）
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run bitcask_row_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_bitcask::bitcask::vlog::VLogRef;
use pks_bitcask::bitcask_backend::serialize::row_codec::deserialize_row_json;
use pks_bitcask::bitcask_backend::serialize::types::decode_self_describing_payload;
use std::sync::Arc;

fuzz_target!(|data: &[u8]| {
    // 1. VLogRef 定长解码：>=10B 必须成功，往返无损；<10B 必须 None 不 panic
    if data.len() >= 10 {
        if let Some(r) = VLogRef::decode(data) {
            assert_eq!(
                r.encode(),
                &data[..10],
                "VLogRef decode→encode 非无损"
            );
        } else {
            panic!("VLogRef::decode 对 {} 字节输入返回 None", data.len());
        }
    } else {
        assert!(VLogRef::decode(data).is_none(), "短输入必须被拒绝");
    }

    // 2/3. 行解码：不 panic 即可（None/Some 都是合法结果，schema 未知的
    // 畸形数据允许被拒）
    let _ = deserialize_row_json(data);
    let shared = Arc::new(vec!["f0".to_string(), "f1".to_string(), "f2".to_string()]);
    let _ = decode_self_describing_payload(0, data, &shared);
});
