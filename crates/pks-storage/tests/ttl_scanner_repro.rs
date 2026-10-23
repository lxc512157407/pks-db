// v11 挂账终末复现：PaxBackend + 后台 TTL 扫描线程（线上 server 形态——
// in-process 此前从未启动它，即复现不出的原因）+ paced 批次 + 探针 UPDATE。
// TTL 扫描与批次写入并发：scan→register 窗口内新批写入 bitcask，
// rotate 注册 pax 后清理 bitcask（P1-S1 CAS 防住重写 key，但整批新写入
// 的 ptr 在 scan 后追加——CAS 恒真→删除→若 pax 注册漏了它们即丢行）。
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::{values_to_compact, StorageBackend};
use pks_common::value::CompactValue;
use pks_storage::pax_backend::PaxBackend;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

fn acc_entity6() -> EntityDef {
    EntityDef {
        table_name: "acc".into(),
        fields: vec![
            FieldDef { name: "aid".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "bid".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "abalance".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "filler".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "_pks_uid".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "_pks_owner".into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    }
}

#[test]
fn ttl_scanner_concurrent_batches() {
    let b = Arc::new(PaxBackend::new());
    b.create_table(&acc_entity6()).unwrap();
    // 线上 server 形态：启动 TTL 扫描（短 interval 压缩竞态窗口出现概率）
    // BATCH-128 签名对齐：&self + trait 弧（原 self:&Arc<Self>）
    let arc: std::sync::Arc<dyn pks_common::storage_backend::StorageBackend> = b.clone();
    b.start_ttl_scanner(arc, Duration::from_millis(50));
    let field_names: Vec<String> = acc_entity6().fields.iter().map(|f| f.name.clone()).collect();

    for batch in 0..10 {
        let start = batch * 1000 + 1;
        let rows: Vec<(i64, Vec<CompactValue>)> = (start..start + 1000)
            .map(|g| {
                let mut m = HashMap::new();
                m.insert("aid".to_string(), serde_json::json!(g));
                m.insert("bid".to_string(), serde_json::json!(1));
                m.insert("abalance".to_string(), serde_json::json!(0));
                m.insert("filler".to_string(), serde_json::json!(""));
                (g, values_to_compact(&m, &field_names))
            })
            .collect();
        let refs: Vec<(i64, &[CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        b.insert_many_binary("acc", &refs).unwrap();
        let mut patch = HashMap::new();
        patch.insert("abalance".to_string(), serde_json::json!({"$add": 1}));
        b.update_atomic_with_txn("acc", start, &patch, None).unwrap();
        std::thread::sleep(Duration::from_millis(80));
    }
    // 让 TTL 扫描跑完最后一批的 rotate
    std::thread::sleep(Duration::from_millis(400));

    let mut missing = Vec::new();
    for g in 1..=10000 {
        if b.get("acc", g).unwrap().is_none() {
            missing.push(g);
        }
    }
    eprintln!("ttl-scanner: missing={}", missing.len());
    if !missing.is_empty() {
        eprintln!("first 10: {:?}", &missing[..missing.len().min(10)]);
    }
    assert!(missing.is_empty(), "TTL 并发下丢 {} 行", missing.len());
}
