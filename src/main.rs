/// PKS-DB CLI 入口
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, OrderBy, SortDirection};
use serde_json::{json, Value};
use std::collections::HashMap;

fn main() {
    tracing_subscriber::fmt::init();
    println!("PKS-DB v{}", pks_db::PKS_DB_VERSION);
    println!("AI Agent Native Database - DSQP Protocol Direct Execution Engine");
    println!();

    let db = PksDb::open_memory().expect("打开数据库失败");

    db.create_table(EntityDef {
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
                name: "role".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("创建表失败");

    for (name, age, role) in [
        ("Alice", 28, "admin"),
        ("Bob", 35, "user"),
        ("Carol", 24, "admin"),
    ] {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!([
                ("name".into(), json!(name)),
                ("age".into(), json!(age)),
                ("role".into(), json!(role)),
            ])),
            ..Default::default()
        };
        let res = db.execute(&req).expect("插入失败");
        println!("插入: {:?}", res.total);
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters: HashMap::from([("users".into(), json!({"age": {"$gt": 25}}))]),
        fields: HashMap::from([("users".into(), vec!["name".into(), "age".into()])]),
        ..Default::default()
    };
    let res = db.execute(&req).expect("查询失败");
    println!("\n查询 age > 25: 共 {} 条", res.total.unwrap_or(0));
    for row in &res.data {
        println!("  {:?}", row);
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        order_by: vec![OrderBy {
            field: "name".into(),
            direction: SortDirection::Asc,
        }],
        ..Default::default()
    };
    let res = db.execute(&req).expect("排序查询失败");
    println!("\n按 name 升序:");
    for row in &res.data {
        println!("  {:?}", row);
    }

    let stats = db.cache_stats();
    println!("\n缓存: {} 条, {} 次命中", stats.entries, stats.total_hits);
    println!("\nPKS-DB 运行成功!");
}
