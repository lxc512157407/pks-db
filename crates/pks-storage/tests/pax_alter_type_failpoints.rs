//! G-02 收口：ALTER COLUMN TYPE 崩溃安全验证（fail-rs 故障注入）。
//!
//! 两个注入点（`failpoints` feature 门控，生产构建零开销）：
//! 1. `pax_alter_type_reencode`：块重编码循环中失败 → 整体 Err 上抛，
//!    **原表零半程态**（旧类型/旧值完整，内存半成品块随 Err 丢弃，
//!    不落任何盘面）——重开后数据仍按旧类型可读。
//! 2. `pax_alter_type_schema_sync`：物理重编码完成后、schema 双通道同步前
//!    失败 → pax 块已是新类型（内存态）；此窗口崩溃重开必须仍能读出
//!    **保真值**（save 全脏标记 → checkpoint 以重编码后块为准），
//!    不得出现行丢失或位错值。
//!
//! 运行：cargo test -p pks-storage --features failpoints --test pax_alter_type_failpoints

#![cfg(feature = "failpoints")]

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_storage::pax_backend::PaxBackend;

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

fn row(id: i64, v: serde_json::Value) -> std::collections::HashMap<String, serde_json::Value> {
    let mut m = std::collections::HashMap::new();
    m.insert("id".to_string(), serde_json::json!(id));
    m.insert("v".to_string(), v);
    m
}

/// 建库 + 两批各 1000 行（跨块）+ 排干，返回 (dir, db)。
fn setup() -> (tempfile::TempDir, PaxBackend) {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::open_path(dir.path()).unwrap();
    b.create_table(&entity("t_fp")).unwrap();
    for id in 1..=1000i64 {
        b.insert("t_fp", id, row(id, serde_json::json!(id))).unwrap();
    }
    b.rotate_hot_to_cold("t_fp").unwrap();
    for id in 1001..=2000i64 {
        b.insert("t_fp", id, row(id, serde_json::json!(id))).unwrap();
    }
    b.rotate_hot_to_cold("t_fp").unwrap();
    (dir, b)
}

/// 注入点 1：重编码中途失败——原表零半程态。
#[test]
fn failpoint_reencode_midway_keeps_original() {
    let (dir, b) = setup();

    fail::cfg("pax_alter_type_reencode", "return").unwrap();
    let result = b.alter_column_type__shell("t_fp", "v", &FieldType::F64, false);
    fail::cfg("pax_alter_type_reencode", "off").unwrap();
    assert!(result.is_err(), "注入失败必须上抛 Err");

    // 落盘后重开：旧类型 + 旧值完整（零半程态 = 中止后表未被修改）
    b.save(dir.path()).unwrap();
    let b2 = PaxBackend::open_path(dir.path()).unwrap();
    // 判型（tables 私有，集成测试走值形态）：I64 读出 json!(1)（is_i64），
    // F64 读出 json!(1.0)（is_f64）——中止 = 零半程态，必须仍是整型。
    for id in [1i64, 1001, 2000] {
        let r = b2.get("t_fp", id).unwrap().expect("行应存在");
        let v = r.get("v").unwrap().to_json_value();
        assert!(v.is_i64(), "id={id} 中止后类型保持旧型 I64，got {v}");
        assert_eq!(v, serde_json::json!(id), "id={id} 中止后值保真");
    }
}

/// 注入点 2：重编码完成、schema 同步前失败——已重编码数据不得损坏。
#[test]
fn failpoint_schema_sync_window_data_intact() {
    let (dir, b) = setup();

    fail::cfg("pax_alter_type_schema_sync", "return").unwrap();
    let result = b.alter_column_type__shell("t_fp", "v", &FieldType::F64, false);
    fail::cfg("pax_alter_type_schema_sync", "off").unwrap();
    assert!(result.is_err(), "注入失败必须上抛 Err");

    // 此窗口 pax 块已是新类型（内存态）；save 全脏标记把重编码块整体落盘。
    // 重开后值保真（F64 读出 = id as f64），无行丢失。
    b.save(dir.path()).unwrap();
    let b2 = PaxBackend::open_path(dir.path()).unwrap();
    let mut count = 0usize;
    for id in 1..=2000i64 {
        if let Some(r) = b2.get("t_fp", id).unwrap() {
            count += 1;
            assert_eq!(
                r.get("v").unwrap().to_json_value(),
                serde_json::json!(id as f64),
                "id={id} 窗口崩溃后值保真（F64）"
            );
        }
    }
    assert_eq!(count, 2000, "窗口崩溃不得丢行");
}

/// 对照组：无注入时全路径成功（两注入点均 off，确认埋点零扰动）。
#[test]
fn failpoint_off_passthrough_success() {
    let (dir, b) = setup();
    b.alter_column_type__shell("t_fp", "v", &FieldType::F64, false)
        .expect("无注入时宽化应成功");
    b.save(dir.path()).unwrap();
    let b2 = PaxBackend::open_path(dir.path()).unwrap();
    let r = b2.get("t_fp", 2000).unwrap().unwrap();
    assert_eq!(r.get("v").unwrap().to_json_value(), serde_json::json!(2000.0));
}
