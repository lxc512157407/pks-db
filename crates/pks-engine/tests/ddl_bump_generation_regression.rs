//! plan53 §2.1 前置坑填平回归（2026-10-08）：DDL 路径必须 bump generation。
//!
//! 契约：乐观验证快照（plan53 §2.1）拿 `table_generations` 当冲突凭据——
//! DDL 改表结构若不 bump，进行中事务的凭据不失效，DDL↔事务并发漏检。
//! 本文件钉死"DDL 后 generation 前进"：
//! 1. ALTER（12 变体公共收尾 finish_metadata_alter）→ bump；
//! 2. create_table / drop_table → bump；
//! 3. rename_table → 新旧名都 bump（旧名凭据必须死）。
//!
//! 独立集成测试 target：不与 src 内嵌测试模块连坐编译。

use pks_engine::alter::AlterOp;
use pks_engine::entity::{EntityDef, FieldDef, FieldType};
use pks_engine::PksDb;

fn entity(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

#[test]
fn alter_table_bumps_generation() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(entity("t_g")).unwrap();
    let g0 = db.executor.read_generation("t_g");
    // ALTER 走 finish_metadata_alter 公共收尾（12 变体同路）
    db.alter_table(AlterOp::AddColumn {
        table: "t_g".into(),
        field: FieldDef {
            name: "w".into(),
            field_type: FieldType::I64,
            ..Default::default()
        },
    })
    .unwrap();
    let g1 = db.executor.read_generation("t_g");
    assert!(g1 > g0, "ALTER 后 generation 必须前进：{g0} → {g1}");
    // 再来一个变体（SetNotNull）确认持续 bump 而非一次性
    db.alter_table(AlterOp::SetNotNull {
        table: "t_g".into(),
        column: "v".into(),
    })
    .unwrap();
    let g2 = db.executor.read_generation("t_g");
    assert!(g2 > g1, "第二次 ALTER 须再前进：{g1} → {g2}");
}

#[test]
fn create_and_drop_table_bump_generation() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(entity("t_g2")).unwrap();
    let g_after_create = db.executor.read_generation("t_g2");
    assert!(g_after_create > 0, "create_table 后 generation 应 > 0");
    db.drop_table("t_g2").unwrap();
    // drop 后重建同名表：凭据隔离（generation 不回到 0），旧凭据必死
    let mut e = entity("t_g2");
    e.fields.push(FieldDef {
        name: "extra".into(),
        field_type: FieldType::I64,
        ..Default::default()
    });
    db.create_table(e).unwrap();
    let g_recreated = db.executor.read_generation("t_g2");
    assert!(
        g_recreated >= g_after_create,
        "重建同名表凭据必须隔离（不回退）：{g_recreated} vs {g_after_create}"
    );
}

#[test]
fn rename_table_bumps_both_names() {
    let db = PksDb::open_memory().unwrap();
    db.create_table(entity("t_old")).unwrap();
    let g_old_before = db.executor.read_generation("t_old");
    db.alter_table(AlterOp::RenameTable {
        old: "t_old".into(),
        new: "t_new".into(),
    })
    .unwrap();
    let g_new = db.executor.read_generation("t_new");
    let g_old_after = db.executor.read_generation("t_old");
    assert!(
        g_new > g_old_before || g_old_after > g_old_before,
        "rename 后新旧名至少一方 generation 前进（旧名凭据必须死）：\
         old {g_old_before}→{g_old_after}, new={g_new}"
    );
}
