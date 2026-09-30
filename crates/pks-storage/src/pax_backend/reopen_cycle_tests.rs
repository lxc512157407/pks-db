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
        ..Default::default()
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
    assert_eq!(
        row1.get("name").unwrap().as_str(),
        Some("alice2"),
        "WAL replay/重载取最新值"
    );
    // delete 语义守恒
    assert!(b2.get("users", 2).unwrap().is_none(), "row2 已删");
    // schema 注册守恒
    assert!(b2.entity_graph_arc().get("users").is_some(), "schema 重载");
}

/// P1-D5 结论 A：聚类模式（`open_path_no_wal`）——不打开、也不重放本地 pax.wal。
/// 数据经 `save` 落 .pax 基线后 reopen 守恒（恢复路径 = .pax 基线，不依赖 pax.wal）；
/// 对照 `open_path`（非聚类）仍保留 pax.wal。
#[test]
fn open_path_no_wal_cluster_mode_disables_local_wal() {
    let dir = tempfile::tempdir().unwrap();
    let dir_path = dir.path().to_path_buf();

    {
        let b = PaxBackend::new_persistent_no_wal(&dir_path).expect("new_persistent_no_wal");
        assert!(!b.wal_is_enabled(), "聚类模式不打开本地 pax.wal");
        b.create_table(&reopen_entity()).unwrap();
        b.insert("users", 1, row_values(1, "alice", 30)).unwrap();
        b.save(&dir_path).expect("save 落 .pax 基线");
    }

    // 经 open_path_no_wal 重开：仅 .pax 基线（无 pax.wal，无 replay）
    let b2 = PaxBackend::open_path_no_wal(&dir_path).expect("open_path_no_wal");
    assert!(!b2.wal_is_enabled(), "重开后仍无本地 WAL");
    let row1 = b2.get("users", 1).unwrap().expect("row1 经 .pax 基线恢复");
    assert_eq!(row1.get("name").unwrap().as_str(), Some("alice"));
    assert!(b2.entity_graph_arc().get("users").is_some(), "schema 重载");

    // 对照：带 WAL 的 open_path 仍是 wal 开（非聚类/嵌入式路径不变）
    let b3 = PaxBackend::open_path(&dir_path).expect("open_path");
    assert!(b3.wal_is_enabled(), "非聚类模式保留 pax.wal");
}

/// PAX 系统列旁车（`<table>.pax.sys`）闭环：`save()` 走 `wal_checkpoint` 截断 WAL
/// 后，`$vector` 只能由冷层旁车承载——reopen 必须逐位还原（docs/design/
/// vector-durability.md §6.2/§6.3 #3/#7）。**这是与「崩溃恢复走 WAL replay」互补的
/// 冷层路径**（引擎 `PksDb::flush` 不调 `save`，故该路径由后端单测直接守护）。
#[test]
fn reopen_save_open_preserves_system_values_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let dir_path = dir.path().to_path_buf();
    let want = vec![1.0f32, 2.0, 3.5, -4.25];

    {
        let b = PaxBackend::new_with_wal(&dir_path).expect("new_with_wal");
        b.create_table(&reopen_entity()).unwrap();
        let mut m = row_values(1, "alice", 30);
        m.insert("$vector".into(), serde_json::json!(want));
        b.insert("users", 1, m).unwrap();
        // save：rotate 热区 → .pax + .pax.sys → wal_checkpoint（截断 WAL）
        b.save(&dir_path).expect("save 落盘");
    }

    assert!(
        dir_path.join("users.pax.sys").exists(),
        "含系统列的 save 应产生 users.pax.sys 旁车"
    );

    // 无 WAL 重开（不依赖 replay）：系统列必须来自旁车
    let b2 = PaxBackend::open_path_no_wal(&dir_path).expect("open_path_no_wal");
    let row1 = b2.get("users", 1).unwrap().expect("row1 恢复");
    assert_eq!(row1.get("name").unwrap().as_str(), Some("alice"));
    match row1.system_values.get("$vector") {
        Some(pks_common::value::CompactValue::Vector(v)) => {
            assert_eq!(&v[..], &want[..], "冷层旁车回读必须逐位无损")
        }
        other => panic!("系统列应经旁车还原为 Vector，得到 {other:?}；行 system_values={:?}", row1.system_values),
    }
    // 位置契约：系统列不进位置数组
    assert!(
        !row1.field_names.iter().any(|n| n == "$vector"),
        "$vector 不得进入 field_names（位置契约零冲击）"
    );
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
    let row7 = b2
        .get("users", 7)
        .unwrap()
        .expect("WAL replay 恢复未落盘行");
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
            b.insert("users", i, row_values(i, &format!("u{i}"), 20 + i))
                .unwrap();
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
