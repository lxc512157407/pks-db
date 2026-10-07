//! ADD CONSTRAINT 存量行校验回归（2026-10-01）。
//!
//! SQL 标准语义（PG/MySQL 同）：`ALTER TABLE ADD CONSTRAINT {CHECK|FOREIGN KEY}`
//! 时**校验存量行**——存量违例则 ADD 整体失败（约束未挂上），不能出现"挂上后
//! 存量违例行继续躺着、约束只拦新写入"的半吊子状态。
//!
//! - UNIQUE 路径此前已有存量预检（`index_unique_violation_on_create`）；
//! - CHECK / FOREIGN KEY 路径此前缺失（本回归钉死补上的行为）。
//!
//! 独立集成测试 target：不与 src 内嵌测试模块（同事 WIP 域）连坐编译，
//! 沿用 alter_addcolumn_regression.rs 先例。

use pks_engine::alter::AlterOp;
use pks_engine::entity::{EntityDef, FieldDef, FieldType, ForeignKeyConstraint};
use pks_engine::PksDb;
use std::collections::HashMap;

fn two_col_table(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn insert(db: &PksDb, table: &str, id: i64, v: i64) {
    let mut row = HashMap::new();
    row.insert("id".to_string(), serde_json::Value::from(id));
    row.insert("v".to_string(), serde_json::Value::from(v));
    db.storage().insert(table, id, row).unwrap();
}

#[test]
fn add_check_rejects_when_existing_rows_violate() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(two_col_table("t_chk")).unwrap();
    insert(&db, "t_chk", 1, 5); // 合法
    insert(&db, "t_chk", 2, -1); // 存量违例行（v > 0 不满足）

    let err = db
        .alter_table(AlterOp::AddCheckConstraint {
            table: "t_chk".into(),
            name: Some("chk_v_pos".into()),
            expr: "v > 0".into(),
        })
        .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("chk_v_pos") && msg.contains("violated by existing row"),
        "ADD CHECK 须因存量违例被拒: {msg}"
    );
    // 约束未挂上：拿掉违例行后重新 ADD 应成功（证明失败时确实没插入 entity.checks）
    let entity = db.entity_graph();
    assert!(
        !entity.get("t_chk").unwrap().checks.contains_key("chk_v_pos"),
        "ADD 失败后约束不得残留"
    );
    // 修复存量数据（删除违例行场景模拟：清空后重插合法行），重新 ADD 成功
    db.storage().delete_binary("t_chk", 2).unwrap();
    db.alter_table(AlterOp::AddCheckConstraint {
        table: "t_chk".into(),
        name: Some("chk_v_pos".into()),
        expr: "v > 0".into(),
    })
    .expect("存量修复后 ADD CHECK 应成功");
    let entity = db.entity_graph();
    assert!(entity.get("t_chk").unwrap().checks.contains_key("chk_v_pos"));
}

#[test]
fn add_check_passes_on_compliant_existing_rows() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(two_col_table("t_chk_ok")).unwrap();
    insert(&db, "t_chk_ok", 1, 5);
    insert(&db, "t_chk_ok", 2, 100);
    db.alter_table(AlterOp::AddCheckConstraint {
        table: "t_chk_ok".into(),
        name: Some("chk_pos".into()),
        expr: "v > 0".into(),
    })
    .expect("全部合法时 ADD CHECK 应成功");
}

#[test]
fn add_foreign_key_rejects_existing_orphan_rows() {
    let db = PksDb::open_memory().unwrap();
    let mut parent = two_col_table("t_fk_parent");
    parent
        .fields
        .iter_mut()
        .find(|f| f.name == "v")
        .unwrap()
        .field_type = FieldType::I64;
    db.create_table(parent).unwrap();
    db.create_table(two_col_table("t_fk_child")).unwrap();
    // 父表引用值：v ∈ {10, 20}
    insert(&db, "t_fk_parent", 1, 10);
    insert(&db, "t_fk_parent", 2, 20);
    // 子表：一行合法（v=10），一行孤儿（v=99）
    insert(&db, "t_fk_child", 1, 10);
    insert(&db, "t_fk_child", 2, 99);

    let err = db
        .alter_table(AlterOp::AddForeignKey {
            table: "t_fk_child".into(),
            fk: ForeignKeyConstraint {
                name: "fk_child_parent".into(),
                columns: vec!["v".into()],
                ref_table: "t_fk_parent".into(),
                ref_columns: vec!["v".into()],
                on_delete: pks_engine::entity::ReferentialAction::default(),
                on_update: pks_engine::entity::ReferentialAction::default(),
                match_kind: pks_engine::entity::FkMatchKind::default(),
            },
        })
        .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("fk_child_parent") && msg.contains("violated by existing row"),
        "ADD FK 须因存量孤儿行被拒: {msg}"
    );
    // 约束未挂上
    let entity = db.entity_graph();
    assert!(
        !entity
            .get("t_fk_child")
            .unwrap()
            .foreign_keys
            .contains_key("fk_child_parent"),
        "ADD 失败后 FK 不得残留"
    );
    // 清除孤儿行后重新 ADD 成功
    db.storage().delete_binary("t_fk_child", 2).unwrap();
    db.alter_table(AlterOp::AddForeignKey {
        table: "t_fk_child".into(),
        fk: ForeignKeyConstraint {
            name: "fk_child_parent".into(),
            columns: vec!["v".into()],
            ref_table: "t_fk_parent".into(),
            ref_columns: vec!["v".into()],
            on_delete: pks_engine::entity::ReferentialAction::default(),
            on_update: pks_engine::entity::ReferentialAction::default(),
            match_kind: pks_engine::entity::FkMatchKind::default(),
        },
    })
    .expect("孤儿行清除后 ADD FK 应成功");
}

#[test]
fn add_foreign_key_allows_null_fk_values() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(two_col_table("t_fk_p2")).unwrap();
    db.create_table(two_col_table("t_fk_c2")).unwrap();
    insert(&db, "t_fk_p2", 1, 10);
    // 子表 FK 列 NULL（JSON 删除该字段模拟 NULL 豁免语义中的"NULL/缺失"）
    let mut row: HashMap<String, serde_json::Value> = HashMap::new();
    row.insert("id".to_string(), serde_json::Value::from(1));
    db.storage().insert("t_fk_c2", 1, row).unwrap();
    db.alter_table(AlterOp::AddForeignKey {
        table: "t_fk_c2".into(),
        fk: ForeignKeyConstraint {
            name: "fk_c2_p2".into(),
            columns: vec!["v".into()],
            ref_table: "t_fk_p2".into(),
            ref_columns: vec!["v".into()],
            on_delete: pks_engine::entity::ReferentialAction::default(),
            on_update: pks_engine::entity::ReferentialAction::default(),
        },
    })
    .expect("FK 列 NULL/缺失行应豁免存量校验");
}
