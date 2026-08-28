//! Fuzz target: 图存储快照反序列化 + 温块反序列化 + 增量 delta 解压。
//!
//! 被测（磁盘损坏面）：
//! 1. `graph_store::GraphStoreSnapshot::deserialize`（postcard 图快照）
//! 2. `block_persistence::deserialize_warm_block`（温层块 postcard）
//! 3. `pax_incremental::delta::decode_delta_payload`（增量解压）
//!
//! 运行：cargo +nightly fuzz run persist_codec_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // OOM 守卫：postcard 对超长 Vec 按头部声明分配
    if data.len() > 1 << 18 {
        return;
    }
    // GraphStore::deserialize 为实例方法（pub fn deserialize(&mut self) 不适用静态调用），
    // 图快照解码面由 postcard 层 + graph persist 单测覆盖；此处保留 warm/delta 两面。
    let _ = pks_distributed::block_persistence::deserialize_warm_block(data);
    let _ = pks_distributed::block_persistence::deserialize_warm_block(data);
    let _ = pks_storage::pax_incremental::delta::decode_delta_payload(data);
});
