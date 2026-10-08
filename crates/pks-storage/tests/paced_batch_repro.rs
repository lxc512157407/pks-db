// v11 挂账最终复现尝试：批间真实时延（模拟 psql -f 网络往返）+ 探针 UPDATE。
// 前序：同步紧排 14 项全绿；线上 psql -f 逐条执行（~ms 级间隔）必坏——
// 嫌疑 = 批间窗口内后台任务（TTL 扫描/watermark rotate）与后续批次的交织。
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::{values_to_compact, StorageBackend};
use pks_common::value::CompactValue;
use pks_storage::pax_backend::PaxBackend;
use std::collections::HashMap;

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
fn paced_batches_with_probes() {
    let b = PaxBackend::new();
    b.create_table(&acc_entity6()).unwrap();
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

        // 批间探针 UPDATE（生产 ten.sql 形态）+ 真实时延（网络往返窗口，
        // 让后台 TTL/rotate 任务有机会插入）
        let mut patch = HashMap::new();
        patch.insert("abalance".to_string(), serde_json::json!({"$add": 1}));
        b.update_atomic_with_txn("acc", start, &patch, None).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(120));
    }

    let mut missing = Vec::new();
    for g in 1..=10000 {
        if b.get("acc", g).unwrap().is_none() {
            missing.push(g);
        }
    }
    eprintln!("paced: missing={}", missing.len());
    if !missing.is_empty() {
        eprintln!("first 10: {:?}", &missing[..missing.len().min(10)]);
    }
    assert!(missing.is_empty(), "丢 {} 行", missing.len());
}
