//! 热区重定向原型的持久化链路诊断（决策文档 2026-10-02 §七 验证产出）。
//!
//! **修复后契约（2026-10-03 旧让位新语义，recluster.rs drop_duplicate_rows_in_blocks）**：
//! 冷区 key 的新版本经重定向写入热区后，save→rotate→reopen 终值=新版本：
//! - rotate 的 `drop_duplicate_rows_in_blocks`（BATCH8-8.3，防"上轮已旋转
//!   旧行的重复搬运"）判重方向对新版本场景相反：key 已在 key_index →
//!   软删**新**行（它防的是旧行重扫，撞上的是新版搬运）；
//! - `insert_block_keys` 覆盖 key_index 条目（软删行的 key 照样注册），
//!   旧块行失去索引可达性——get 返回 None 而非回退旧值；
//! - cleanup 删掉热区新版本 → 两头皆空。
//!
//! 产品路径未踩坑的原因：`update_with_txn__shell` 的热区守卫（bitcask
//! `is_some` 才同步）使冷区 key 的更新从不进 bitcask——rotate 从未见过
//! "冷旧+热新"序列。热区写重定向产品化的**前置修复项**即此。

use std::collections::HashMap;

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_storage::pax_backend::PaxBackend;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "orders".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "status".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "ver".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn ver_of(db: &PaxBackend, k: i64) -> Option<i64> {
    StorageBackend::get(db, "orders", k)
        .unwrap()
        .map(|row| row.get("ver").and_then(|v| v.as_i64()).unwrap_or(-999))
}

/// 重定向语义：get 合并 → 整行直写 bitcask 热区（与 bench 同款原语）。
fn redirect_update(db: &PaxBackend, k: i64, ver: i64) {
    let old = StorageBackend::get(db, "orders", k).unwrap().unwrap();
    let mut merged: HashMap<String, serde_json::Value> = (*old).clone().into_hashmap();
    merged.insert("status".to_string(), serde_json::json!("shipped"));
    merged.insert("ver".to_string(), serde_json::json!(ver));
    StorageBackend::replace(db.bitcask_diag(), "orders", k, merged).unwrap();
}

/// 特征断言：重定向后 save/reopen 净丢更新（当前缺陷的行为契约）。
/// 修复 rotate 判重方向 + key_index 不覆盖软删条目后，本断言应改为
/// `assert_eq!(ver_of(&db2, k), Some(42))` 并翻绿。
#[test]
fn diag_redirect_update_lost_on_rotate() {
    let dir = tempfile::tempdir().unwrap();
    let db = PaxBackend::open_path(dir.path()).unwrap();
    db.create_table(&entity()).unwrap();
    for k in 0..200i64 {
        let mut row = HashMap::new();
        row.insert("id".to_string(), serde_json::json!(k));
        row.insert("status".to_string(), serde_json::json!("paid"));
        row.insert("ver".to_string(), serde_json::json!(0));
        db.insert("orders", k, row).unwrap();
    }
    db.save(dir.path()).unwrap();
    drop(db);
    let db = PaxBackend::open_path(dir.path()).unwrap();

    let k = 7i64;
    redirect_update(&db, k, 42);

    // 内存态正确（热区优先）
    assert_eq!(ver_of(&db, k), Some(42), "save 前内存读应为新版本");
    // 热区副本存在
    assert_eq!(
        StorageBackend::get(db.bitcask_diag(), "orders", k)
            .unwrap()
            .map(|r| r.get("ver").and_then(|v| v.as_i64())),
        Some(Some(42)),
        "save 前热区应持有新版本"
    );

    db.save(dir.path()).unwrap();
    drop(db);
    let db2 = PaxBackend::open_path(dir.path()).unwrap();

    // ── 修复后判据（2026-10-03 旧让位新语义生效）──
    // 修复前：None——新版被 dedup 软删 + key_index 覆盖使旧版不可达，两头皆空。
    // 修复后：终值 = 42（热区新版本经 rotate 接管，旧块行软删让位）。
    let got = ver_of(&db2, k);
    assert_eq!(
        got, Some(42),
        "rotate 必须保留热区新版本（旧让位新语义）；若回退 None/Some(0) = 修复回退"
    );
    // 行数守恒：旧块行软删但全表计数不丢行（旧版被新版取代，1 行仍在）
    let cnt = db2
        .scan_columns("orders", &[])
        .unwrap()
        .iter()
        .map(|c| c.num_rows())
        .sum::<usize>();
    assert_eq!(cnt, 200, "rotate 旧让位新不得丢行（软删不等于消失，计数含删）");
}
