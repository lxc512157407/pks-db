//! 投影/distinct/null处理变异攻击
use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, OrderBy, SortDirection};
use serde_json::json;
use std::collections::HashMap;

fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("创建DB失败");
    db.create_table(EntityDef {
        table_name: "t".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("创建表失败");
    let rows = vec![(1, "Alice", 25), (2, "Bob", 30), (3, "Alice", 25)];
    for (id, name, age) in rows {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t".to_string(),
            data: json!({"id": id, "name": name, "age": age}),
            ..Default::default()
        })
        .expect("插入失败");
    }
    db
}

fn fields_of(fs: &[&str]) -> HashMap<String, Vec<String>> {
    HashMap::from([("t".to_string(), fs.iter().map(|s| s.to_string()).collect())])
}

/// 投影单字段
#[test]
fn project_single_field() {
    let db = make_db();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            fields: fields_of(&["name"]),
            ..Default::default()
        })
        .expect("查询失败");
    assert_eq!(resp.data.len(), 3);
}

/// 投影不存在的字段（不应panic）
#[test]
fn project_nonexistent_field() {
    let db = make_db();
    let resp = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "t".to_string(),
        fields: fields_of(&["ghost"]),
        ..Default::default()
    });
    match resp {
        Ok(r) => println!("投影不存在字段返回 {} 行", r.data.len()),
        Err(e) => println!("投影不存在字段报错: {}", e),
    }
}

/// $set null 到字段
#[test]
fn set_null_value() {
    let db = make_db();
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "t".to_string(),
        data: json!({"name": null}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    })
    .expect("update失败");

    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");

    let name = resp.data.first().and_then(|r| r.get("name")).cloned();
    println!("$set null 后 name = {:?}", name);
}

/// $unset 字段
#[test]
fn unset_field() {
    let db = make_db();
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "t".to_string(),
        data: json!({"name": {"$unset": true}}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    });
    match result {
        Ok(_) => println!("$unset 成功"),
        Err(e) => println!("$unset 报错: {}", e),
    }
}

/// distinct 去重
#[test]
fn distinct_query() {
    let db = make_db();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            distinct: true,
            ..Default::default()
        })
        .expect("查询失败");
    // 有3行，其中2行完全相同(Alice,25)，distinct后应去重为2行
    println!(
        "distinct 返回 {} 行（期望2，因Alice/25重复）",
        resp.data.len()
    );
}

/// 按可能null的字段排序（不panic）
#[test]
fn sort_with_null_values() {
    let db = PksDb::open_memory().expect("创建DB失败");
    db.create_table(EntityDef {
        table_name: "t".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "age".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("创建表失败");

    for id in 1..=5 {
        let data = if id % 2 == 0 {
            json!({"id": id, "age": id * 10})
        } else {
            json!({"id": id})
        };
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t".to_string(),
            data,
            ..Default::default()
        })
        .expect("插入失败");
    }

    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "t".to_string(),
        order_by: vec![OrderBy {
            field: "age".to_string(),
            direction: SortDirection::Asc,
            nulls_first: None,
        }],
        ..Default::default()
    });
    match result {
        Ok(r) => println!("含null排序成功，{} 行", r.data.len()),
        Err(e) => println!("含null排序失败: {}", e),
    }
}

/// 投影 + 过滤组合
#[test]
fn projection_with_filter() {
    let db = make_db();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            fields: fields_of(&["id", "age"]),
            filters: HashMap::from([("name".to_string(), json!("Alice"))]),
            ..Default::default()
        })
        .expect("查询失败");

    assert_eq!(resp.data.len(), 2, "Alice有2条");
    for row in &resp.data {
        assert!(row.get("id").is_some());
        assert!(row.get("age").is_some());
    }
}
