//! plan60 G-02 / plan61 §六.2：ALTER COLUMN TYPE 物理重编码回归（2026-10-08）。
//!
//! 行为契约（storage 钩子 + engine 接线）：
//! 1. 数值族 widening（i64→f64）自动放行，**值保真**（42 → 42.0）；
//! 2. 数值族 narrowing（f64→i64）无 USING 拒绝（截断风险显式授权）；
//! 3. narrowing 带 USING 授权成功（值按 as_i64 语义截断）；
//! 4. 跨族（i64→string）无 USING 拒绝、带 USING 成功（值按 json 串化）；
//! 5. 大块多块 + 已落盘块：重开（reopen）后值按新类型可读（全脏落盘纪律）；
//! 6. cast 失败的活行整体拒绝（零半程态——表保持旧类型不变）。

use crate::pax_backend::PaxBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;
use std::sync::Arc;

/// 三列表：id(I64 PK) / v(I64) / s(String)。
fn entity(name: &str, v_type: FieldType) -> EntityDef {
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
                field_type: v_type,
                ..Default::default()
            },
            FieldDef {
                name: "s".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn backend(dir: &std::path::Path) -> PaxBackend {
    PaxBackend::new_with_wal(dir).expect("new_with_wal")
}

fn row(id: i64, v: serde_json::Value) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("id".to_string(), serde_json::json!(id));
    m.insert("v".to_string(), v);
    m.insert("s".to_string(), serde_json::json!(format!("row{id}")));
    m
}

#[test]
fn widening_i64_to_f64_preserves_values() {
    let dir = tempfile::tempdir().unwrap();
    let b = backend(dir.path());
    let ent = entity("t_w", FieldType::I64);
    b.create_table(&ent).unwrap();
    for id in 1..=10 {
        b.insert("t_w", id, row(id, serde_json::json!(id * 42))).unwrap();
    }
    b.rotate_hot_to_cold("t_w").unwrap();

    // widening：I64 → F64（自动放行）
    b.alter_column_type__shell("t_w", "v", &FieldType::F64, false)
        .expect("widening 应成功");
    // schema 槽已是新型（storage 壳职责 = PaxTable.field_types；entity 元数据更新是
    // engine 层（alter.rs）职责，由 pks-engine 端到端测试覆盖）
    {
        let ta = b.tables.get("t_w").unwrap();
        let t = ta.lock();
        assert_eq!(t.field_types[1], FieldType::F64, "pax field_types[v] 应更新为 F64");
    }

    // 值保真：读回 42.0 形态且数值相等
    for id in 1..=10i64 {
        let r = b.get("t_w", id).unwrap().expect("行应存在");
        let v = r.get("v").expect("v 列");
        let expect = (id * 42) as f64;
        assert_eq!(v.to_json_value(), serde_json::json!(expect), "id={id} 值保真");
    }
}

#[test]
fn narrowing_f64_to_i64_requires_using() {
    let dir = tempfile::tempdir().unwrap();
    let b = backend(dir.path());
    b.create_table(&entity("t_n", FieldType::F64)).unwrap();
    for id in 1..=3 {
        b.insert("t_n", id, row(id, serde_json::json!(id as f64 * 1.5))).unwrap();
    }
    b.rotate_hot_to_cold("t_n").unwrap();

    // 无 USING：拒绝（截断风险）
    let err = b
        .alter_column_type__shell("t_n", "v", &FieldType::I64, false)
        .expect_err("narrowing 无 USING 必须拒绝");
    assert!(
        err.to_string().contains("USING"),
        "拒绝消息应指明 USING 要求：{err}"
    );

    {
        let ta = b.tables.get("t_n").unwrap();
        let t = ta.lock();
        assert_eq!(t.field_types[1], FieldType::F64, "拒绝后 schema 不得变");
    }

    // 带 USING：授权成功（as_i64 截断语义）
    b.alter_column_type__shell("t_n", "v", &FieldType::I64, true)
        .expect("USING 授权应成功");
    let r = b.get("t_n", 1).unwrap().unwrap();
    assert_eq!(r.get("v").unwrap().to_json_value(), serde_json::json!(1));
    let r = b.get("t_n", 2).unwrap().unwrap();
    assert_eq!(r.get("v").unwrap().to_json_value(), serde_json::json!(3));
}

#[test]
fn cross_family_requires_using() {
    let dir = tempfile::tempdir().unwrap();
    let b = backend(dir.path());
    b.create_table(&entity("t_c", FieldType::I64)).unwrap();
    b.insert("t_c", 1, row(1, serde_json::json!(42))).unwrap();
    b.rotate_hot_to_cold("t_c").unwrap();

    // 跨族无 USING：拒绝
    let err = b
        .alter_column_type__shell("t_c", "v", &FieldType::String, false)
        .expect_err("跨族无 USING 必须拒绝");
    assert!(err.to_string().contains("USING"), "拒绝消息：{err}");

    // 带 USING：成功（数值串化）
    b.alter_column_type__shell("t_c", "v", &FieldType::String, true)
        .expect("跨族 USING 授权应成功");
    let r = b.get("t_c", 1).unwrap().unwrap();
    let v = r.get("v").unwrap().to_json_value();
    assert_eq!(v.as_str(), Some("42"), "I64→String 应串化为 '42'：{v:?}");
}

#[test]
fn alter_column_type_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    {
        let b = backend(dir.path());
        b.create_table(&entity("t_r", FieldType::I64)).unwrap();
        // 跨两批（多块）：批 A 1000 行 + 批 B 1000 行
        for id in 1..=1000 {
            b.insert("t_r", id, row(id, serde_json::json!(id))).unwrap();
        }
        b.rotate_hot_to_cold("t_r").unwrap();
        for id in 1001..=2000 {
            b.insert("t_r", id, row(id, serde_json::json!(id))).unwrap();
        }
        b.rotate_hot_to_cold("t_r").unwrap();
        b.alter_column_type__shell("t_r", "v", &FieldType::F64, false)
            .expect("宽化应成功");
        // 落盘（save 写 .pax，全脏标记保证整表刷新）
        b.save(dir.path()).expect("save");
    }
    // 重开：open_path = schema 装载 + .pax 加载 + WAL 回放三合一。
    // 职责分层：entity 元数据（schemas/*.json）由 engine 层 PksDb 更新
    //（alter.rs 接线，pks-engine 端到端测试覆盖）；storage 壳承诺的是
    // **pax 块数据跨 save/reopen 保真**（全脏标记 → checkpoint 整体覆盖）。
    let b2 = PaxBackend::open_path(dir.path()).expect("reopen");
    // pax field_types 保持（save 落盘的 schema 从 entity 恢复——直接 storage
    // 层测试未改 entity，故此处断言块数据值保真，型由 field_types 见证）
    {
        let ta = b2.tables.get("t_r").unwrap();
        let t = ta.lock();
        assert_eq!(t.field_types[1], FieldType::F64, "pax field_types 跨重开保持");
    }
    // 值保真抽查（首批/尾批/中段）
    for id in [1i64, 500, 1001, 2000] {
        let r = b2
            .get("t_r", id)
            .unwrap()
            .unwrap_or_else(|| panic!("id={id} 行应存在"));
        let expect = id as f64;
        assert_eq!(
            r.get("v").unwrap().to_json_value(),
            serde_json::json!(expect),
            "id={id} 重开后值保真"
        );
    }
}

#[test]
fn uncastable_value_aborts_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let b = backend(dir.path());
    b.create_table(&entity("t_a", FieldType::String)).unwrap();
    // 活行含不可转 I64 的串
    b.insert("t_a", 1, row(1, serde_json::json!("not-a-number"))).unwrap();
    b.insert("t_a", 2, row(2, serde_json::json!("7"))).unwrap();
    b.rotate_hot_to_cold("t_a").unwrap();

    // 转 I64：id=1 行不可转 → 整体拒绝
    let err = b
        .alter_column_type__shell("t_a", "v", &FieldType::I64, true)
        .expect_err("不可转活行必须整体拒绝");
    assert!(err.to_string().contains("cannot be cast"), "拒绝消息：{err}");

    // 零半程态：schema 未动 + 全部行仍可按旧型读
    let eg = b.entity_graph_arc();
    let ent = eg.get("t_a").unwrap();
    assert_eq!(
        ent.fields.iter().find(|f| f.name == "v").unwrap().field_type,
        FieldType::String,
        "拒绝后 schema 应保持字符串"
    );
    drop(ent);
    let r = b.get("t_a", 1).unwrap().unwrap();
    assert_eq!(r.get("v").unwrap().to_json_value(), serde_json::json!("not-a-number"));
}


#[test]
fn zz_diag_rename_data_intact() {
    use pks_common::storage_backend::StorageBackend;
    let dir = tempfile::tempdir().unwrap();
    let b = backend(dir.path());
    b.create_table(&entity("t_rn_a", pks_common::entity::FieldType::I64)).unwrap();
    let mut m: HashMap<String, serde_json::Value> = HashMap::new();
    m.insert("id".to_string(), serde_json::json!(11));
    m.insert("v".to_string(), serde_json::json!(42));
    m.insert("s".to_string(), serde_json::json!("x"));
    StorageBackend::insert(&b, "t_rn_a", 11, m).unwrap();
    // rename 前查
    let before = StorageBackend::get(&b, "t_rn_a", 11).unwrap();
    eprintln!("DIAG before rename: {:?}", before.map(|r| r.values.len()));
    b.rename_table("t_rn_a", "t_rn_b").unwrap();
    // rename 后按新名查
    let after_new = StorageBackend::get(&b, "t_rn_b", 11).unwrap();
    eprintln!("DIAG after rename (new name): {:?}", after_new.map(|r| r.values.len()));
    let rows_new = StorageBackend::scan(&b, "t_rn_b").unwrap();
    eprintln!("DIAG scan new name rows={}", rows_new.len());
}
