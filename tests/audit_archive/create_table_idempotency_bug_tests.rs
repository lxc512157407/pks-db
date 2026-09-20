//! create_table 重复创建静默覆盖bug验证
//!
//! Bug: 重复 create_table 同一表名会静默覆盖 schema，不报错

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

/// Bug验证：重复 create_table 应报错，而非静默覆盖
#[test]
fn duplicate_create_table_silent_overwrite() {
    let db = PksDb::open_memory().expect("创建DB失败");

    // 第一次：表 t1 有字段 a
    db.create_table(EntityDef {
        table_name: "t1".to_string(),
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
                name: "a".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("第一次创建应成功");

    // 第二次：同表名 t1，但字段变成 b（不同schema）
    let result = db.create_table(EntityDef {
        table_name: "t1".to_string(),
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
                name: "b".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    });

    match result {
        Ok(_) => {
            println!("BUG: 重复 create_table 静默覆盖成功（应报错）");
            // 验证 schema 是否被覆盖
            let entity = db.get_entity("t1").expect("应能获取entity");
            println!(
                "覆盖后字段: {:?}",
                entity.fields.iter().map(|f| &f.name).collect::<Vec<_>>()
            );
        }
        Err(e) => println!("正确拒绝重复创建: {}", e),
    }
}

/// 对照：不同表名创建应成功
#[test]
fn different_table_names_ok() {
    let db = PksDb::open_memory().expect("创建DB失败");
    db.create_table(EntityDef {
        table_name: "t1".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    })
    .expect("t1应成功");
    db.create_table(EntityDef {
        table_name: "t2".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    })
    .expect("t2应成功");
}

/// Bug验证：覆盖后旧数据是否还在（schema不一致风险）
#[test]
fn overwrite_schema_data_consistency() {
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
                name: "old_field".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("第一次创建");

    // 插入数据
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "old_field": "data"}),
        ..Default::default()
    })
    .expect("插入失败");

    // 覆盖 schema（去掉 old_field，加 new_field）
    let _ = db.create_table(EntityDef {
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
                name: "new_field".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    });

    // 查询旧数据
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            ..Default::default()
        })
        .expect("查询失败");

    println!("schema覆盖后旧数据: {:?}", resp.data);
    // 旧数据可能用旧schema写入，新schema读取，可能不一致
}
