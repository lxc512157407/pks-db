//! 字段类型验证变异攻击测试
//!
//! 攻击方向：插入与 schema 声明类型不匹配的值，验证是否被拒绝

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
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
                name: "age".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "active".to_string(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("创建表失败");
    db
}

/// Bug验证：向 I64 字段插入字符串应被拒绝或转换
#[test]
fn insert_string_into_i64_field() {
    let db = make_db();
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "age": "twenty"}),
        ..Default::default()
    });
    match result {
        Ok(_resp) => {
            // 如果成功，读回来检查
            let r = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "t".to_string(),
                    filters: HashMap::from([("id".to_string(), json!(1))]),
                    ..Default::default()
                })
                .expect("查询失败");
            println!("插入字符串到i64字段：data={:?}", r.data);
            // 如果存了 "twenty"，说明类型验证缺失
        }
        Err(e) => println!("正确拒绝: {}", e),
    }
}

/// Bug验证：向 String 字段插入数字
#[test]
fn insert_number_into_string_field() {
    let db = make_db();
    let _ = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "name": 12345}),
        ..Default::default()
    });
    let r = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");
    let name = r.data.first().and_then(|row| row.get("name"));
    println!("数字插入String字段: {:?}", name);
}

/// Bug验证：向 Bool 字段插入字符串
#[test]
fn insert_string_into_bool_field() {
    let db = make_db();
    let _ = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "active": "yes"}),
        ..Default::default()
    });
    let r = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");
    let active = r.data.first().and_then(|row| row.get("active"));
    println!("字符串插入Bool字段: {:?}", active);
}

/// Bug验证：浮点数插入 I64 字段（截断？四舍五入？拒绝？）
#[test]
fn insert_float_into_i64_field() {
    let db = make_db();
    let _ = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "age": 25.9}),
        ..Default::default()
    });
    let r = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");
    let age = r.data.first().and_then(|row| row.get("age")).cloned();
    println!("浮点25.9插入i64字段: {:?}", age);
    // 如果静默截断为25或存为25.9，都是潜在问题
}

/// Bug验证：null 插入非null字段
#[test]
fn insert_null_into_nonnull_field() {
    let db = make_db();
    // age 不是 nullable:false（只有id是），所以 null 应该可以
    // 但 id 是 nullable:false
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": null, "age": 20}),
        ..Default::default()
    });
    match result {
        Ok(_) => println!("BUG: null 插入非null主键成功！"),
        Err(e) => println!("正确拒绝null主键: {}", e),
    }
}

/// Bug验证：未知字段插入
#[test]
fn insert_unknown_field() {
    let db = make_db();
    let _ = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "unknown_field": "value", "another": 999}),
        ..Default::default()
    });
    let r = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");
    println!("未知字段插入后行: {:?}", r.data.first());
    // 未知字段是否被存储？是否被忽略？
}

/// Bug验证：数组插入标量字段
#[test]
fn insert_array_into_scalar_field() {
    let db = make_db();
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "age": [1, 2, 3]}),
        ..Default::default()
    });
    match result {
        Ok(_) => {
            let r = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "t".to_string(),
                    filters: HashMap::from([("id".to_string(), json!(1))]),
                    ..Default::default()
                })
                .expect("查询失败");
            println!(
                "数组插入i64字段: {:?}",
                r.data.first().and_then(|row| row.get("age"))
            );
        }
        Err(e) => println!("正确拒绝数组: {}", e),
    }
}

/// Bug验证：对象插入标量字段
#[test]
fn insert_object_into_scalar_field() {
    let db = make_db();
    let _ = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "age": {"nested": "object"}}),
        ..Default::default()
    });
    let r = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");
    println!(
        "对象插入i64字段: {:?}",
        r.data.first().and_then(|row| row.get("age")).cloned()
    );
}
