use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use std::collections::HashMap;

fn main() {
    let entity = EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "salary".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        cluster_by: None,
    };

    let backend = PaxBackend::new();
    backend.create_table(&entity).unwrap();

    let values = [
        CompactValue::I64(1),
        CompactValue::String("user_1".into()),
        CompactValue::I64(26),
        CompactValue::F64(50100.0),
        CompactValue::String("active".into()),
    ];
    backend.insert_binary("users", 1, &values).unwrap();

    let row = backend.get("users", 1).unwrap().unwrap();
    println!("row.key={}", row.key);
    println!(
        "name={}",
        row.get("name").unwrap().as_str().unwrap_or("")
    );
    println!(
        "salary={}",
        row.get("salary")
            .unwrap()
            .as_f64()
            .map(|v| v.to_string())
            .unwrap_or_default()
    );
    println!("status={}", row.get("status").unwrap().as_str().unwrap_or(""));
    println!("bitcask insert + pax get smoke test passed");
}
