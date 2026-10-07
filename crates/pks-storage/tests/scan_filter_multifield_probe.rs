//! 存储层直打：多字段 AND filters 的 scan_filtered 匹配（DELETE 零删定位）。
//! 绕开 router/executor，直接对 PaxBackend StorageBackend::scan_filtered 喂
//! 与 DELETE 转译同款的 filters 形态（{"col0":{"$gt":50},"col1":{"$lt":15}}）。

use std::collections::HashMap;

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_storage::pax_backend::PaxBackend;

#[test]
fn scan_filtered_multi_field_and() {
    let db = PaxBackend::new();
    db.create_table(&EntityDef {
        table_name: "_sf".into(),
        fields: vec![
            FieldDef { name: "pk".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "col0".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "col1".into(), field_type: FieldType::F64, ..Default::default() },
        ],
        ..Default::default()
    });
    // 与探针同数据：i*7%97 与 10.0+i
    for i in 0..10i64 {
        let mut row = HashMap::new();
        row.insert("pk".to_string(), serde_json::json!(i));
        row.insert("col0".to_string(), serde_json::json!(i * 7 % 97));
        row.insert("col1".to_string(), serde_json::json!(10.0 + i as f64));
        StorageBackend::insert(&db, "_sf", i, row).unwrap();
    }

    // 基线：全扫 10 行
    let all = StorageBackend::scan_filtered(&db, "_sf", &HashMap::new()).unwrap();
    println!("[sf] 空 filters 行数 = {}", all.len());

    // 单字段 $gt（对照：router 探针里能删 2 行）
    let mut f1: HashMap<String, serde_json::Value> = HashMap::new();
    f1.insert("col0".to_string(), serde_json::json!({"$gt": 50}));
    let r1 = StorageBackend::scan_filtered(&db, "_sf", &f1).unwrap();
    println!("[sf] col0>50 = {} 行（期望 2：col0=56,63）", r1.len());

    // 多字段 AND（零删形态）
    let mut f2: HashMap<String, serde_json::Value> = HashMap::new();
    f2.insert("col0".to_string(), serde_json::json!({"$gt": 50}));
    f2.insert("col1".to_string(), serde_json::json!({"$lt": 15.0}));
    let r2 = StorageBackend::scan_filtered(&db, "_sf", &f2).unwrap();
    println!("[sf] col0>50 AND col1<15 = {} 行（期望 0：col0=56 在 pk=8 col1=18；col0=63 在 pk=9 col1=19）", r2.len());

    // 有交集的多字段 AND（应匹配 ≥1 行）
    let mut f3: HashMap<String, serde_json::Value> = HashMap::new();
    f3.insert("col0".to_string(), serde_json::json!({"$gt": 50}));
    f3.insert("col1".to_string(), serde_json::json!({"$lt": 19.0}));
    let r3 = StorageBackend::scan_filtered(&db, "_sf", &f3).unwrap();
    println!("[sf] col0>50 AND col1<19 = {} 行（期望 1：pk=8）", r3.len());

    // $or（executor 剥 $or 前的原始形态直喂）
    let mut f4: HashMap<String, serde_json::Value> = HashMap::new();
    f4.insert("$or".to_string(), serde_json::json!([
        {"pk": {"$lte": 3}}, {"pk": {"$gte": 8}}
    ]));
    let r4 = StorageBackend::scan_filtered(&db, "_sf", &f4).unwrap();
    println!("[sf] $or[pk<=3, pk>=8] = {} 行（期望 6）", r4.len());
}
