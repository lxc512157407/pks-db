// PKS-DB 5 分钟快速入门示例
// 运行方式：cargo run --example hello_world

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::{DsqpOperation, DsqpRequest, PksResult, memory_db};
use serde_json::json;

fn main() -> PksResult<()> {
    // 1. 创建内存数据库
    let db = memory_db()?;

    // 2. 定义表结构
    db.create_table(EntityDef {
        table_name: "greetings".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "message".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    })?;

    // 3. 插入数据
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "greetings".into(),
        data: json!({ "message": "Hello, PKS-DB!" }),
        ..Default::default()
    })?;

    // 4. 查询数据
    let result = db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "greetings".into(),
        ..Default::default()
    })?;

    println!("{}", serde_json::to_string_pretty(&result)?);

    Ok(())
}
