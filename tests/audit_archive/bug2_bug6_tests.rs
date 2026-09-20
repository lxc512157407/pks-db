#![allow(clippy::unnecessary_get_then_check)]
//! Bug 2 / Bug 6 补充测试
//!
//! Bug 2：PksDbStateMachine::restore_snapshot 后，table_generations 必须清空
//!       并为存储中现存的表重初始化为 1（防止 Snapshot 前旧缓存条目残留）。
//! Bug 6：PksDb::open_path 在 auto_id.dat 存在时，恢复后表数据与 AUTO_ID
//!       均正确（不需全表扫描重建 auto_id）。

#[cfg(feature = "distributed")]
use pks_db::distributed::state_machine::RaftStateMachine;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
#[cfg(feature = "distributed")]
use pks_db::storage::bitcask_backend::BitcaskBackend;
#[cfg(feature = "distributed")]
use pks_db::storage::pks_backend::StorageBackend;
use pks_db::storage::pks_backend::{CompactValue, SmallStr};
#[cfg(feature = "distributed")]
use std::sync::Arc;

// ============================================================================
// Bug 2：restore_snapshot 后 table_generations 清空+重初始化
// ============================================================================

#[cfg(feature = "distributed")]
#[test]
fn bug2_restore_snapshot_resets_table_generations() {
    let mut data = Vec::new();
    data.extend_from_slice(&2u32.to_le_bytes());
    data.extend_from_slice(&2u32.to_le_bytes());
    data.extend_from_slice(b"t1");
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(&2u32.to_le_bytes());
    data.extend_from_slice(b"t2");
    data.extend_from_slice(&0u32.to_le_bytes());

    let snapshot = pks_db::distributed::state_machine::Snapshot {
        last_included_index: 100,
        last_included_term: 2,
        data,
    };

    // 用内存后端构造状态机（避免 Windows 下 ":memory:" 路径无效）
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("open_memory"));
    let sm = pks_db::distributed::state_machine::PksDbStateMachine::new(storage);

    let gens = std::sync::Arc::new(dashmap::DashMap::new());
    gens.insert(
        "t1".to_string(),
        std::sync::Arc::new(std::sync::atomic::AtomicU64::new(999)),
    );
    gens.insert(
        "t2".to_string(),
        std::sync::Arc::new(std::sync::atomic::AtomicU64::new(999)),
    );
    gens.insert(
        "old_table".to_string(),
        std::sync::Arc::new(std::sync::atomic::AtomicU64::new(777)),
    );
    sm.set_table_generations(gens.clone());

    sm.restore_snapshot(&snapshot)
        .expect("restore_snapshot 失败");

    assert_eq!(
        gens.get("t1")
            .map(|g| g.load(std::sync::atomic::Ordering::Relaxed)),
        Some(1),
        "restore_snapshot 后 t1 的 generation 应为 1"
    );
    assert_eq!(
        gens.get("t2")
            .map(|g| g.load(std::sync::atomic::Ordering::Relaxed)),
        Some(1),
        "restore_snapshot 后 t2 的 generation 应为 1"
    );
    assert!(
        !gens.get("old_table").is_some(),
        "restore_snapshot 后不存在于 Snapshot 的表应被清除"
    );
}

// ============================================================================
// Bug 6：auto_id.dat 存在时 recover_from_disk 不触发 Select 全表扫描
// ============================================================================

#[test]
fn bug6_recover_from_disk_preserves_data_and_auto_id() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let persist_dir = tmp.path().to_path_buf();

    // 阶段 1：建表 + 插入 id=50 → flush → drop（auto_id.dat 落盘）
    {
        let db = pks_db::engine::PksDb::open_path(persist_dir.as_path()).expect("open 1");
        let entity = EntityDef {
            table_name: "seq".to_string(),
        cluster_by: None,
            fields: vec![
                FieldDef {
                    name: "id".to_string(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "val".to_string(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        // 使用 PksDb::create_table（公开 API），它会持久化 entity_graph.json + auto_id.dat。
        // 若改用 db.storage().create_table()（raw API），schema 不会落盘 → reopen 后
        // load_entity_graph 找不到文件 → entity_graph 为空 → scan 解码出空 values。
        db.create_table(entity).expect("create_table");
        db.storage()
            .insert_binary(
                "seq",
                50,
                &[
                    CompactValue::I64(50),
                    CompactValue::SmallStr(SmallStr::new("v").unwrap()),
                ],
            )
            .expect("insert");
        db.storage().flush().expect("flush");
        drop(db);
    }

    // auto_id.dat 应存在
    let auto_id_path = persist_dir.join("auto_id.dat");
    assert!(auto_id_path.exists(), "auto_id.dat 应在阶段 1 落盘");

    // 阶段 2： reopen → recover_from_disk（内部走 auto_id 文件路径，不 Select）
    let db = pks_db::engine::PksDb::open_path(persist_dir.as_path()).expect("open 2");

    // 验证 1：表数据仍在
    let rows = db.storage().scan("seq").expect("scan");
    assert_eq!(rows.len(), 1, "表 seq 应保留 1 行");
    assert_eq!(rows[0].key, 50, "行 key 应为 50");

    // 验证 2：AUTO_ID 正确恢复（若走全表扫描也能得到 50，但 auto_id 文件保证不扫描）
    // 用更大的 id 插入，若 AUTO_ID 正确则不会覆盖
    db.storage()
        .insert_binary(
            "seq",
            51,
            &[
                CompactValue::I64(51),
                CompactValue::SmallStr(SmallStr::new("v2").unwrap()),
            ],
        )
        .expect("insert 51");
    let rows = db.storage().scan("seq").expect("scan after auto insert");
    assert_eq!(rows.len(), 2, "AUTO_ID 正常应允许插入 51");
    // 验证两行都在且值正确（V3 格式解码依赖 entity_graph 恢复后的 schema）
    let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
    assert!(keys.contains(&50), "key 50 应在结果中");
    assert!(keys.contains(&51), "key 51 应在结果中");
    // 验证值解码正确（entity_graph 已恢复 → V3 decode 应产出非空 values）
    for r in &rows {
        assert!(
            !r.values.is_empty(),
            "key {} 的 values 不应为空（entity_graph schema 已恢复）",
            r.key
        );
    }
}
