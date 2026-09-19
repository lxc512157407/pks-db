//! R21 reopen 闭环深靶（llvm-cov 77.51% 洼地定点）：
//! backend_impl::open 的 schemas 重载 + .pax 重载 + WAL replay 自动建表三路，
//! 以及 mod.rs wal_append_batch/wal_sync 经由 open_path 往返的覆盖。
//!
//! 持久化约定（mod.rs open_path 文档）：`<dir>/schemas/*.json` + `<dir>/<table>.pax`
//! + `<dir>/pax.wal`。save 与 open_path 对称。

use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;
use std::path::Path;

fn reopen_entity() -> EntityDef {
    EntityDef {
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
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        cluster_by: None,
    }
}

fn row_values(id: i64, name: &str, age: i64) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), serde_json::json!(id));
    m.insert("name".into(), serde_json::json!(name));
    m.insert("age".into(), serde_json::json!(age));
    m
}

/// 全闭环：create_table（schema 落盘）→ DML（WAL 记账）→ save（.pax 落盘）
/// → drop → open_path（schemas 重载 + .pax 重载 + WAL replay）→ 数据守恒。
#[test]
fn reopen_full_cycle_data_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let dir_path = dir.path().to_path_buf();

    {
        let b = PaxBackend::new_with_wal(&dir_path).expect("new_with_wal");
        b.create_table(&reopen_entity()).unwrap();
        b.insert("users", 1, row_values(1, "alice", 30)).unwrap();
        b.insert("users", 2, row_values(2, "bob", 40)).unwrap();
        b.update("users", 1, row_values(1, "alice2", 31)).unwrap();
        b.delete("users", 2).unwrap();
        b.save(&dir_path).expect("save 落盘");
        // drop：WAL drain 保证在途条目持久化
    }

    let b2 = PaxBackend::open_path(&dir_path).expect("open_path");
    // .pax/WAL 恢复：update 后的值
    let row1 = b2.get("users", 1).unwrap().expect("row1 恢复");
    assert_eq!(row1.get("name").unwrap().as_str(), Some("alice2"), "WAL replay/重载取最新值");
    // delete 语义守恒
    assert!(b2.get("users", 2).unwrap().is_none(), "row2 已删");
    // schema 注册守恒
    assert!(b2.entity_graph_arc().get("users").is_some(), "schema 重载");
}

/// WAL-replay 自动建表分支：表有 schema 无 .pax 时，replay 从 schema 建空表
/// 并回放 WAL 行（崩溃恢复语义：未 save 的数据不丢）。
#[test]
fn reopen_wal_replay_auto_creates_table_without_pax() {
    let dir = tempfile::tempdir().unwrap();
    let dir_path = dir.path().to_path_buf();

    {
        let b = PaxBackend::new_with_wal(&dir_path).expect("new_with_wal");
        b.create_table(&reopen_entity()).unwrap();
        // 只写 WAL，不 save（无 .pax 文件）
        b.insert("users", 7, row_values(7, "grace", 45)).unwrap();
        b.insert("users", 8, row_values(8, "heidi", 50)).unwrap();
        // drop 触发 WAL drain 落盘
    }

    assert!(
        !dir_path.join("users.pax").exists(),
        "本测试前提：未 save 无 .pax"
    );
    let b2 = PaxBackend::open_path(&dir_path).expect("open_path");
    let row7 = b2.get("users", 7).unwrap().expect("WAL replay 恢复未落盘行");
    assert_eq!(row7.get("name").unwrap().as_str(), Some("grace"));
    assert!(b2.get("users", 8).unwrap().is_some());
}

/// lazy 变体 reopen：open_path_lazy 与 eager 恢复语义一致（行读走磁盘基线按需解压）。
#[test]
fn reopen_lazy_variant_same_semantics() {
    let dir = tempfile::tempdir().unwrap();
    let dir_path = dir.path().to_path_buf();

    {
        let b = PaxBackend::new_with_wal(&dir_path).expect("new_with_wal");
        b.create_table(&reopen_entity()).unwrap();
        for i in 0..50 {
            b.insert("users", i, row_values(i, &format!("u{i}"), 20 + i)).unwrap();
        }
        b.save(&dir_path).expect("save");
    }

    let b2 = PaxBackend::open_path_lazy(&dir_path).expect("open_path_lazy");
    let row = b2.get("users", 13).unwrap().expect("lazy 恢复");
    assert_eq!(row.get("name").unwrap().as_str(), Some("u13"));
    let row = b2.get("users", 49).unwrap().expect("lazy 末行");
    assert_eq!(row.get("age").unwrap().as_i64(), Some(69));
}

/// insert_many_typed 批量路径经 WAL 记账后 reopen 守恒（wal_append_batch 批量面）。
#[test]
fn reopen_after_batch_insert_preserves_rows() {
    let dir = tempfile::tempdir().unwrap();
    let dir_path = dir.path().to_path_buf();

    {
        let b = PaxBackend::new_with_wal(&dir_path).expect("new_with_wal");
        b.create_table(&reopen_entity()).unwrap();
        let keys: Vec<i64> = (0..100).collect();
        let id_col: Vec<i64> = (0..100).collect();
        let name_owned: Vec<String> = (0..100).map(|i| format!("batch{i}")).collect();
        let name_col: Vec<&str> = name_owned.iter().map(|s| s.as_str()).collect();
        let age_col: Vec<i64> = (0..100).map(|i| 30 + i).collect();
        // TypedColumnSlice 按实体字段序（id/name/age）位置对应
        b.insert_many_typed(
            "users",
            &keys,
            &[
                TypedColumnSlice::I64(&id_col),
                TypedColumnSlice::Str(&name_col),
                TypedColumnSlice::I64(&age_col),
            ],
        )
        .expect("批量插入");
        // 不 save：批量行仅存 WAL（drop 时 drain 落盘）
    }

    let b2 = PaxBackend::open_path(&dir_path).expect("open_path");
    let row = b2.get("users", 63).unwrap().expect("批量行 WAL replay");
    assert_eq!(row.get("name").unwrap().as_str(), Some("batch63"));
    let _ = Path::new(".");
}
