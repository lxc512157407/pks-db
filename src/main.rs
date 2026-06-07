use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, OrderBy, SortDirection};
use serde_json::json;
use std::collections::HashMap;

fn main() {
    tracing_subscriber::fmt::init();
    println!("PKS-DB v{}", pks_db::PKS_DB_VERSION);
    let db = PksDb::open_memory().expect("open db failed");
    db.create_table(EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "age".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    }).expect("create table failed");
    for (name, age) in [("Alice", 28), ("Bob", 35), ("Carol", 24)] {
        let req = DsqpRequest { operation: DsqpOperation::Insert, table: "users".into(), data: json!({"name": name, "age": age}), ..Default::default() };
        let _ = db.execute(&req).expect("insert failed");
    }
    let req = DsqpRequest { operation: DsqpOperation::Select, table: "users".into(), ..Default::default() };
    let res = db.execute(&req).expect("select failed");
    println!("users: {} rows", res.total.unwrap_or(0));
    let stats = db.cache_stats();
    println!("cache: {} entries, {} hits", stats.entries, stats.total_hits);
    println!("PKS-DB OK!");
}
