//! Fuzz target: EntityDef 表定义二进制反序列化（entity::schema）。
//!
//! `deserialize_entity` 走 postcard 单一路径（__schema 命名空间）。
//! 畸形字节不得 panic；Err 是合法拒绝。
//!
//! 运行：cargo +nightly fuzz run entity_schema_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_common::entity::schema::deserialize_entity;

fuzz_target!(|data: &[u8]| {
    // 上限防 OOM：postcard 反序列化对超长 Vec 会按头部声明分配
    if data.len() > 1 << 18 {
        return;
    }
    let _ = deserialize_entity(data);
});
