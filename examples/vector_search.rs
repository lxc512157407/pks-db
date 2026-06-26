use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::{DsqpOperation, DsqpRequest, PksResult, memory_db};
use serde_json::json;

fn main() -> PksResult<()> {
    let db = memory_db()?;

    db.create_table(EntityDef {
        table_name: "documents".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "content".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "embedding".into(),
                field_type: FieldType::Json,
                ..Default::default()
            },
        ],
        ..Default::default()
    })?;

    let documents = vec![
        ("Machine learning", vec![0.1, 0.2, 0.3]),
        ("Deep learning", vec![0.2, 0.3, 0.4]),
        ("Natural language processing", vec![0.3, 0.4, 0.5]),
        ("Computer vision", vec![0.4, 0.5, 0.6]),
        ("Database systems", vec![0.9, 0.1, 0.1]),
    ];

    for (i, (content, embedding)) in documents.iter().enumerate() {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "documents".into(),
            data: json!({
                "content": content,
                "embedding": embedding,
            }),
            ..Default::default()
        })?;
        println!("Inserted document {}: {}", i + 1, content);
    }

    let query_vector = vec![0.15, 0.25, 0.35];
    let search_res = db.execute(&DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "documents".into(),
        vector: Some(query_vector.clone()),
        vector_field: Some("embedding".into()),
        top_k: Some(3),
        ..Default::default()
    })?;

    println!("\nVector search for {:?}:", query_vector);
    println!("{}", serde_json::to_string_pretty(&search_res)?);

    let keyword_query = "learning";
    let keyword_res = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "documents".into(),
        filters: [(
            "documents".to_string(),
            json!({"content": {"$contains": keyword_query}}),
        )]
        .into_iter()
        .collect(),
        ..Default::default()
    })?;

    println!("\nKeyword search for '{}':", keyword_query);
    println!("{}", serde_json::to_string_pretty(&keyword_res)?);

    Ok(())
}
