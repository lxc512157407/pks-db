use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::{DsqpOperation, DsqpRequest, PksResult, memory_db};
use serde_json::json;

fn main() -> PksResult<()> {
    let db = memory_db()?;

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
                name: "email".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    })?;

    let insert_res = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({
            "name": "Alice",
            "age": 28,
            "email": "alice@example.com",
        }),
        ..Default::default()
    })?;
    println!(
        "Insert result: {}",
        serde_json::to_string_pretty(&insert_res)?
    );

    let insert_res = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({
            "name": "Bob",
            "age": 32,
            "email": "bob@example.com",
        }),
        ..Default::default()
    })?;
    println!(
        "Insert result: {}",
        serde_json::to_string_pretty(&insert_res)?
    );

    let query_res = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters: [("users".to_string(), json!({"age": {"$gt": 25}}))]
            .into_iter()
            .collect(),
        ..Default::default()
    })?;
    println!(
        "Query result: {}",
        serde_json::to_string_pretty(&query_res)?
    );

    let update_res = db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".into(),
        filters: [("users".to_string(), json!({"name": "Alice"}))]
            .into_iter()
            .collect(),
        data: json!({"age": 29}),
        ..Default::default()
    })?;
    println!(
        "Update result: {}",
        serde_json::to_string_pretty(&update_res)?
    );

    let delete_res = db.execute(&DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "users".into(),
        filters: [("users".to_string(), json!({"name": "Bob"}))]
            .into_iter()
            .collect(),
        ..Default::default()
    })?;
    println!(
        "Delete result: {}",
        serde_json::to_string_pretty(&delete_res)?
    );

    let final_res = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    })?;
    println!("Final table: {}", serde_json::to_string_pretty(&final_res)?);

    Ok(())
}
