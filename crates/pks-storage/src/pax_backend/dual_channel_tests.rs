//! 双写通道一致性测试（P1-S4）
//!
//! PaxBackend 有两条写通道：
//!   - binary 通道（`insert_binary` / `insert_many_binary`）：直写 bitcask 热区
//!   - JSON 通道（`insert` / `insert_with_txn`）：写 pax 列存（+ WAL）
//!
//! 读路径 `get__shell` / `scan__shell` 都是 **bitcask 优先**（热区行覆盖 pax
//! 同键行）。因此 JSON 通道若不回写热区，混用两条通道时会出现
//! "binary 先写 → JSON 后写 → 读到旧值" 的静默陈旧读。
//!
//! 本文件锁定：任一通道的后写都必须对读路径可见。

use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;

fn dual_entity() -> EntityDef {
    EntityDef {
        table_name: "dual".into(),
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
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        cluster_by: None,
        ..Default::default()
    }
}

fn binary_row(name: &str, age: i64) -> Vec<CompactValue> {
    vec![
        CompactValue::I64(1),
        CompactValue::String(name.to_string()),
        CompactValue::I64(age),
    ]
}

fn json_row(name: &str, age: i64) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), serde_json::json!(1));
    m.insert("name".into(), serde_json::json!(name));
    m.insert("age".into(), serde_json::json!(age));
    m
}

fn new_backend() -> PaxBackend {
    let b = PaxBackend::new();
    b.create_table(&dual_entity()).unwrap();
    b
}

/// 核心回归：binary 写 → JSON 写，读必须见到 JSON 的新值（点查 + scan）。
#[test]
fn json_insert_after_binary_write_is_visible() {
    let b = new_backend();
    b.insert_binary("dual", 1, &binary_row("old", 10)).unwrap();
    assert_eq!(
        b.get("dual", 1)
            .unwrap()
            .unwrap()
            .get("name")
            .unwrap()
            .as_str(),
        Some("old"),
        "前置：binary 通道写入可读回"
    );

    // JSON 通道后写
    b.insert("dual", 1, json_row("new", 20)).unwrap();

    let row = b.get("dual", 1).unwrap().expect("点查应命中");
    assert_eq!(
        row.get("name").unwrap().as_str(),
        Some("new"),
        "点查读到新值"
    );
    assert_eq!(row.get("age").unwrap().as_i64(), Some(20), "点查读到新 age");

    let rows = b.scan("dual").unwrap();
    assert_eq!(rows.len(), 1, "同键只有一行");
    assert_eq!(
        rows[0].get("name").unwrap().as_str(),
        Some("new"),
        "scan 读到新值（热区不得盖掉冷区新行）"
    );
}

/// 反向：JSON 写 → binary 写，读必须见到 binary 的新值（既有行为，防回归）。
#[test]
fn binary_insert_after_json_write_is_visible() {
    let b = new_backend();
    b.insert("dual", 1, json_row("old", 10)).unwrap();
    b.insert_binary("dual", 1, &binary_row("new", 20)).unwrap();
    let row = b.get("dual", 1).unwrap().unwrap();
    assert_eq!(row.get("name").unwrap().as_str(), Some("new"));
}

/// JSON 通道写全新 key 时不该凭空在热区造副本（热区无该键 → 不写热区）。
#[test]
fn json_insert_new_key_does_not_create_hot_shadow() {
    let b = new_backend();
    // 本测试守护「JSON 通道新键不造热区副本」的路由契约（sort_cold_flush_by_pk
    // 关时单行走 pax、bitcask 守卫只同步已存在热区键）。默认开后单行走 bitcask，
    // 该断言不再成立（新键主副本本就在热区）；故显式关开关以守护原契约。
    b.set_sort_cold_flush_by_pk(false);
    b.insert("dual", 7, json_row("only", 1)).unwrap();
    let hot = StorageBackend::get(&b.bitcask, "dual", 7).unwrap();
    assert!(hot.is_none(), "JSON 通道新键不应落热区（保持单通道归属）");
    assert_eq!(
        b.get("dual", 7)
            .unwrap()
            .unwrap()
            .get("name")
            .unwrap()
            .as_str(),
        Some("only")
    );
}

/// 事务回滚（纯 pax 键）：rollback 必须把值恢复成事务前快照。
///
/// 2026-09-28 第七轮审计修复的回归挡板：`do_rollback` 原用无 schema 的
/// `deserialize_row` 解 V3 快照字节 → 恒为 None → **rollback 静默不回滚**。
#[test]
fn rollback_restores_pax_only_key() {
    let b = new_backend();
    b.insert("dual", 5, json_row("v1", 1)).unwrap();
    b.begin("t5").unwrap();
    b.insert_with_txn("dual", 5, json_row("v2", 2), Some("t5"))
        .unwrap();
    assert_eq!(
        b.get("dual", 5)
            .unwrap()
            .unwrap()
            .get("name")
            .unwrap()
            .as_str(),
        Some("v2"),
        "前置：事务内写入可见"
    );
    b.rollback("t5").unwrap();
    let row = b.get("dual", 5).unwrap().unwrap();
    assert_eq!(
        row.get("name").unwrap().as_str(),
        Some("v1"),
        "rollback 必须恢复到事务前的值（P0-S6）"
    );
    assert_eq!(
        row.get("age").unwrap().as_i64(),
        Some(1),
        "整行恢复，非仅主键"
    );
}

/// 事务回滚（热区键）：JSON 通道在热区键上的写入 rollback 后热区还原旧值
/// （读路径热区优先，故读者见到旧值即视为已回滚）。
#[test]
fn rollback_restores_hot_key() {
    let b = new_backend();
    b.insert_binary("dual", 1, &binary_row("old", 10)).unwrap();
    b.begin("tx1").unwrap();
    b.insert_with_txn("dual", 1, json_row("new", 20), Some("tx1"))
        .unwrap();
    b.rollback("tx1").unwrap();
    let hot = StorageBackend::get(&b.bitcask, "dual", 1)
        .unwrap()
        .expect("热区行");
    assert_eq!(
        hot.get("name").unwrap().as_str(),
        Some("old"),
        "rollback 后热区恢复旧值（P0-S6）"
    );
    // 读路径热区优先 → 读者同样见到旧值
    assert_eq!(
        b.get("dual", 1)
            .unwrap()
            .unwrap()
            .get("name")
            .unwrap()
            .as_str(),
        Some("old")
    );
}

/// 事务回滚（删除）：txn 内 delete，rollback 后行回来。
#[test]
fn rollback_restores_deleted_row() {
    let b = new_backend();
    b.insert("dual", 9, json_row("keep", 3)).unwrap();
    b.begin("t9").unwrap();
    b.delete_with_txn("dual", 9, Some("t9")).unwrap();
    assert!(b.get("dual", 9).unwrap().is_none(), "前置：事务内删除生效");
    b.rollback("t9").unwrap();
    let row = b.get("dual", 9).unwrap().expect("rollback 后行应回来");
    assert_eq!(row.get("name").unwrap().as_str(), Some("keep"), "P0-S6");
}
