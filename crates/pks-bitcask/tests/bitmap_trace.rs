// v11 终极取证：线上 UPDATE 双触碰后行内容 aid 位变 Null（bitmap/values
// 错位签名），但 in-process executor/bitcask 全绿。此测试在 bitcask 层
// 用【HashMap insert（pgwire 批量真实上游）+ update_many 字面量 +
// update_atomic 算术】精确三连，并在每次操作后 dump journal 原始字节
// 的 V3 bitmap/长度，对比错位出现的操作点。
use pks_bitcask::bitcask_backend::BitcaskBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;

fn acc_entity() -> EntityDef {
    EntityDef {
        table_name: "t".into(),
        fields: vec![
            FieldDef { name: "aid".to_string(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "bid".to_string(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "abalance".to_string(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "filler".to_string(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn dump(be: &BitcaskBackend, key: i64, tag: &str) {
    let bytes = be.engine.get("t", &key.to_le_bytes()).unwrap().unwrap();
    let plain = bytes; // engine.get 返回的已是明文字节
    let bitmap = if plain.len() > 9 && plain[0] == 0x03 {
        Some(u64::from_le_bytes(plain[9..17].try_into().unwrap()))
    } else {
        None
    };
    let row = be.get("t", key).unwrap();
    let aid_val = row
        .as_ref()
        .and_then(|r| r.iter().find(|(k, _)| *k == "aid").map(|(_, v)| format!("{:?}", v)))
        .unwrap_or_else(|| "NO-ROW".into());
    eprintln!("[{tag}] fmt=0x{:02X} len={} bitmap={:?} aid={}", plain[0], plain.len(), bitmap, aid_val);
}

#[test]
fn triple_touch_bitmap_trace() {
    let be = BitcaskBackend::open_memory().unwrap();
    be.create_table(&acc_entity()).unwrap();

    // HashMap 单行 insert（pgwire 批量路径上游形态）
    let mut m = HashMap::new();
    m.insert("aid".to_string(), serde_json::json!(2));
    m.insert("bid".to_string(), serde_json::json!(1));
    m.insert("abalance".to_string(), serde_json::json!(0));
    m.insert("filler".to_string(), serde_json::json!(""));
    be.insert("t", 2, m).unwrap();
    dump(&be, 2, "after insert");

    // 字面量 SET
    let mut lit = HashMap::new();
    lit.insert("abalance".to_string(), serde_json::json!(500));
    be.update_many_with_txn("t", &[2], &lit, None).unwrap();
    dump(&be, 2, "after literal");

    // 算术（$sub 形态）
    let mut ops = HashMap::new();
    ops.insert("abalance".to_string(), serde_json::json!({"$sub": 700}));
    be.update_atomic_with_txn("t", 2, &ops, None).unwrap();
    dump(&be, 2, "after arith");

    // 断言 aid 仍非 Null
    let row = be.get("t", 2).unwrap().unwrap();
    let aid = row.iter().find(|(k, _)| *k == "aid").map(|(_, v)| v.clone());
    assert!(!matches!(aid, Some(pks_common::value::CompactValue::Null)), "aid 变 Null——错位复现");
}
