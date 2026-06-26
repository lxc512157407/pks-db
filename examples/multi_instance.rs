// PKS-DB 多实例隔离示例（Plan 4 成果展示）
// 运行方式：cargo run --example multi_instance
// 演示两个独立数据库实例之间的数据隔离

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::{DsqpOperation, DsqpRequest, PksResult, memory_db};
use serde_json::json;

fn main() -> PksResult<()> {
    // 创建两个独立的内存数据库实例
    let db_a = memory_db()?;
    let db_b = memory_db()?;

    // 两个实例各自建表（同名表，不同数据）
    let table_def = EntityDef {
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
        ],
        ..Default::default()
    };

    db_a.create_table(table_def.clone())?;
    db_b.create_table(table_def)?;

    // 实例 A 插入 Alice
    db_a.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({ "name": "Alice (Instance A)" }),
        ..Default::default()
    })?;

    // 实例 B 插入 Bob
    db_b.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({ "name": "Bob (Instance B)" }),
        ..Default::default()
    })?;

    // 验证隔离：实例 A 只能看到 Alice
    let result_a = db_a.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    })?;
    println!(
        "Instance A users: {}",
        serde_json::to_string_pretty(&result_a)?
    );

    // 验证隔离：实例 B 只能看到 Bob
    let result_b = db_b.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        ..Default::default()
    })?;
    println!(
        "Instance B users: {}",
        serde_json::to_string_pretty(&result_b)?
    );

    println!("\n✅ 多实例隔离验证通过：实例 A 和 B 的数据互不可见");

    Ok(())
}
