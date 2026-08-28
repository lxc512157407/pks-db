//! Fuzz target: PaxWalEntry WAL payload 解码（pax_backend::wal_codec）。
//!
//! 与 wal_decode_fuzz（WAL 帧层）互补：此 target 盖帧内 payload 的
//! PaxWalEntry 解码（table/key/op/字段表）。
//! 往返不变式：合法 entry encode→decode 无损。
//!
//! 运行：cargo +nightly fuzz run wal_codec_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_storage::pax_backend::wal_codec::{PaxWalEntry, PaxWalOp};
use std::collections::HashMap;

fuzz_target!(|data: &[u8]| {
    // Part 1: 畸形输入不 panic
    let _ = PaxWalEntry::decode(data);

    // Part 2: 往返不变式——合法 entry encode→decode 无损
    if data.len() >= 2 {
        let table = format!("t{}", data[0] % 4);
        let key = i64::from(data[1]);
        let op = match data.len() % 3 {
            0 => PaxWalOp::Insert(HashMap::from([(
                "f0".to_string(),
                serde_json::json!(data.len()),
            )])),
            1 => PaxWalOp::Update(HashMap::from([
                ("f0".to_string(), serde_json::json!(data.len())),
                ("f1".to_string(), serde_json::json!("s")),
            ])),
            _ => PaxWalOp::Delete,
        };
        let entry = PaxWalEntry {
            table: table.clone(),
            key,
            op,
        };
        let encoded = entry.encode();
        let decoded = PaxWalEntry::decode(&encoded)
            .expect("合法 entry 解码必须成功");
        assert_eq!(decoded.table, table, "table 往返不一致");
        assert_eq!(decoded.key, key, "key 往返不一致");
        match (&decoded.op, &entry.op) {
            (PaxWalOp::Delete, PaxWalOp::Delete) => {}
            (PaxWalOp::Insert(a), PaxWalOp::Insert(b))
            | (PaxWalOp::Update(a), PaxWalOp::Update(b)) => {
                assert_eq!(a.len(), b.len(), "字段数往返不一致");
                for (k, v) in b {
                    assert_eq!(a.get(k), Some(v), "字段 {k} 往返不一致");
                }
            }
            _ => panic!("op 类型往返不一致"),
        }
    }
});
