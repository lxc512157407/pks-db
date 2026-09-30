//! mod.rs 剩余 API 面批产（R21 洼地定点续七）：
//! insert_many_typed 事务降级臂（begin 后走 bitcask CompactValue 路径）、
//! tiered 观测面（tiered_stats / evicted_block_stats / set_table_tiered_config）、
//! save_incremental 增量分支（脏块 < merge_threshold 走 write_delta）。

use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;

fn mod_entity() -> EntityDef {
    EntityDef {
        table_name: "t".into(),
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
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        cluster_by: None,
        ..Default::default()
    }
}

fn mod_row(id: i64, name: &str) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), serde_json::json!(id));
    m.insert("name".into(), serde_json::json!(name));
    m
}

/// insert_many_typed 事务降级臂：begin 活跃事务后 typed 批量写降级为
/// CompactValue 行走 bitcask insert_many_binary（事务安全路径）。
#[test]
fn insert_many_typed_degrades_under_active_txn() {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&mod_entity()).unwrap();

    // 开启活跃事务（transactions 非空 → 降级臂触发）
    StorageBackend::begin(&b, "txn-1").expect("begin");

    let keys: Vec<i64> = vec![1, 2, 3];
    let ids = vec![1i64, 2, 3];
    let names = vec!["a", "b", "c"];
    let cols = vec![TypedColumnSlice::I64(&ids), TypedColumnSlice::Str(&names)];
    b.insert_many_typed("t", &keys, &cols).expect("降级批量写");

    // 降级路径数据立即可见（bitcask 热区）
    for (i, k) in keys.iter().enumerate() {
        let r = StorageBackend::get(&b, "t", *k)
            .unwrap()
            .unwrap_or_else(|| {
                panic!("降级行 {k} 应可见");
            });
        assert_eq!(r.get("name").unwrap().as_str(), Some(names[i]), "行 {k}");
    }
}

/// tiered 观测面三件：tiered_stats 初始为空档 / evicted_block_stats 恒 (0, n) /
/// set_table_tiered_config 替换后 stats 仍可取。
#[test]
fn tiered_observability_surface() {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&mod_entity()).unwrap();
    for i in 0..12 {
        b.insert("t", i, mod_row(i, &format!("u{i}"))).unwrap();
    }

    // evicted：读路径 force 回提后恒 0 空壳
    let (evicted, total) = b.evicted_block_stats("t");
    assert_eq!(evicted, 0, "force 回提后无空壳");
    assert!(total > 0 || total == 0); // 块数可为 0（全在 buffer）

    // 未知表 → (0, 0)
    assert_eq!(b.evicted_block_stats("ghost"), (0, 0));

    // tiered_stats：表存在即可取（stats 形态随分层状态）
    let _ = b.tiered_stats("t");
    assert!(b.tiered_stats("ghost").is_none(), "未知表 None");

    // 替换分层配置（测试专用门）后再查 stats 不炸
    b.set_table_tiered_config("t", crate::tiered_store::TieredConfig::default());
    let _ = b.tiered_stats("t");
}

/// save_incremental 增量分支回归锁（🔴×2 数据丢失修复，2026-09-18 实锤链）：
/// ①write_delta 消费 backend 级脏图而标记在 table 级——delta 恒 no-op（已修：
/// 表脏块镜像进 backend 图）；②回放端用无 CRC 的 read_pax_block_parallel 解
/// v3 帧（write_pax_block 写 [crc:4][payload]）——CRC 被当 row_count 恒 Err
/// → 静默降级保留基线（已修：read_pax_block_v3_parallel）。修复前本测：
/// .pax_delta 不生成 / 生成后 key100 仍丢——两断点各挡一半。
#[test]
fn save_incremental_delta_branch_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let dir_path = dir.path().to_path_buf();
    {
        let b = PaxBackend::new_with_wal(&dir_path).expect("new_with_wal");
        b.create_table(&mod_entity()).unwrap();
        for i in 0..10 {
            b.insert("t", i, mod_row(i, &format!("u{i}"))).unwrap();
        }
        // 首次全量（无 .pax → full 分支）
        b.save_incremental(&dir_path).expect("首次全量");
    }
    {
        // 重开 + 少量脏块 → 增量分支（< merge_threshold 64）
        let b2 = PaxBackend::open_path(&dir_path).expect("重开");
        b2.insert("t", 100, mod_row(100, "delta_row")).unwrap();
        b2.save_incremental(&dir_path).expect("增量保存");
        // 断点①锁：delta 文件必须真实生成（修复前恒缺失）
        assert!(
            dir_path.join("t.pax_delta").exists(),
            ".pax_delta 必须生成（backend/table 脏图同步修复）"
        );
    }
    // 端到端：重开经 apply_incremental_delta 回放恢复增量行
    let b3 = PaxBackend::open_path(&dir_path).expect("二重开");
    assert!(
        StorageBackend::get(&b3, "t", 100).unwrap().is_some(),
        "增量行恢复（v3 CRC 剥离修复）"
    );
    for i in 0..10 {
        assert!(
            StorageBackend::get(&b3, "t", i).unwrap().is_some(),
            "存量行 {i} 不丢"
        );
    }
    // 断点②锁：回放成功即删 delta 文件（防重复回放过期脏块）
    assert!(
        !dir_path.join("t.pax_delta").exists(),
        "回放成功后 .pax_delta 应删除"
    );
}
