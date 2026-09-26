//! MTR 语料回归复现（2026-09-26）：ADD COLUMN 后扫描，旧 NOT NULL 列不得被补 Null。
//!
//! 语料锚点：corpus/mysql-mtr-slt/alter_table.slt cycle-1——bandID NOT NULL PK +
//! payoutID NOT NULL，8 行合法插入后 `alter table t1 add column new_col int`，
//! `select *` 即炸 `Column 'bandid' is declared as non-nullable but contains
//! null values`。v14 全量 4225 错中该形态 55 处（mysql 38 + tidb 17），全部
//! 指向同一根因。独立集成测试 target：不与 src 内嵌测试模块（同事 WIP 域）
//! 连坐编译。
//!
//! 期望行为：旧 NOT NULL 列数据原样（非 Null）；新列旧行读侧补 Null（合法）。

use pks_engine::alter::AlterOp;
use pks_engine::entity::{EntityDef, FieldDef, FieldType};
use pks_engine::storage::pks_backend::StorageBackend;
use pks_engine::PksDb;
use std::collections::HashMap;

#[test]
fn alter_add_column_scan_keeps_not_null_columns_intact() {
    let db = PksDb::open_memory().unwrap();
    let entity = EntityDef {
        table_name: "t_addscan".to_string(),
        fields: vec![
            FieldDef {
                name: "bandid".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "payoutid".to_string(),
                field_type: FieldType::I64,
                primary_key: false,
                nullable: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).unwrap();

    let storage = db.storage();
    for k in 1..=8i64 {
        let mut row = HashMap::new();
        row.insert("bandid".to_string(), serde_json::Value::from(k));
        row.insert("payoutid".to_string(), serde_json::Value::from(k * 2));
        storage.insert("t_addscan", k, row).unwrap();
    }
    // 落块：让旧行进入 PAX block（宽=2），ADD COLUMN 后读路径须对旧块补第 3 列
    db.flush().unwrap();

    db.alter_table(AlterOp::AddColumn {
        table: "t_addscan".into(),
        field: FieldDef {
            name: "new_col".to_string(),
            field_type: FieldType::I64,
            primary_key: false,
            nullable: true,
            ..Default::default()
        },
    })
    .expect("合法加列应成功");

    let rows = storage.scan("t_addscan").expect("scan 应成功");
    assert_eq!(rows.len(), 8, "8 行都应在");
    for row in &rows {
        let idx_b = row
            .field_names
            .iter()
            .position(|n| n == "bandid")
            .expect("bandid 列应存在");
        let idx_p = row
            .field_names
            .iter()
            .position(|n| n == "payoutid")
            .expect("payoutid 列应存在");
        assert!(
            !matches!(row.values[idx_b], pks_engine::storage::pks_backend::CompactValue::Null),
            "行 key={} bandid 在 ADD COLUMN 后不得为 NULL",
            row.key
        );
        assert!(
            !matches!(row.values[idx_p], pks_engine::storage::pks_backend::CompactValue::Null),
            "行 key={} payoutid 在 ADD COLUMN 后不得为 NULL",
            row.key
        );
    }
}
