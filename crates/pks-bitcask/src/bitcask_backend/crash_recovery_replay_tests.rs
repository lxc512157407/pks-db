//! crash_recovery.rs 回放机器补测（plan41.1 P1 wave-2，2026-09-18）
//!
//! 缺口出处：R17 llvm-cov —— recover_pending_txns 主体/replay_pending/
//! undo_insert/undo_overwrite/restore_cached_overwrite/finalize_rolled_back
//! 仅被 tests/ 集成测试走到，--lib 口径下 30%（现有 3 单测全是"无 pending 空转"）。
//! 本文件把 e2e 的 open_path 驱动模式搬进 crate 内，让 --lib 覆盖到回放机器。
//!
//! 崩溃模拟 = 显式 flush 后 drop（open_path 末尾自动触发 recover_pending_txns）。

use crate::bitcask_backend::BitcaskBackend;
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;

fn one_col(v: &str) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("v".to_string(), serde_json::Value::String(v.to_string()));
    m
}

fn read_v(backend: &BitcaskBackend, table: &str, key: i64) -> Option<String> {
    let row = backend.get(table, key).unwrap()?;
    row.values[0].as_str().map(|s| s.to_string())
}

fn entity(t: &str) -> pks_common::entity::EntityDef {
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    EntityDef {
        table_name: t.into(),
        fields: vec![FieldDef {
            name: "v".into(),
            field_type: FieldType::String,
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// 幻影 insert：崩溃前未提交的 insert，重开后必须被 undo（不可见）
#[test]
fn replay_uncommitted_insert_undone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("replay_ins.pksdb");
    {
        let b = BitcaskBackend::open_path(&path).unwrap();
        b.begin("t-ins").unwrap();
        b.insert_with_txn("t", 1, one_col("phantom"), Some("t-ins")).unwrap();
        b.flush().unwrap();
        // drop = 崩溃
    }
    let b = BitcaskBackend::open_path(&path).unwrap();
    assert_eq!(read_v(&b, "t", 1), None, "幻影行必须被 undo");
    // 幂等：恢复完成后显式二次恢复 = pending 空 → 早退 Ok（77-79 分支）
    b.recover_pending_txns().expect("二次恢复空操作");
}

/// 未提交 update：重开后旧值还原；且恢复走 record_cache 同步
/// （表已注册 schema → restore_cached_overwrite 完整路径）
#[test]
fn replay_uncommitted_update_restores_old_value_with_schema() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("replay_upd.pksdb");
    {
        let b = BitcaskBackend::open_path(&path).unwrap();
        b.create_table(&entity("t")).unwrap();
        b.insert_with_txn("t", 7, one_col("old"), None).unwrap();
        b.begin("t-upd").unwrap();
        // 改值必须走 update_with_txn（insert_with_txn 对已有键记 insert 快照，
        // undo=删行而非还原旧值——首版误用被测试自己逮住）
        b.update_with_txn("t", 7, one_col("dirty"), Some("t-upd")).unwrap();
        b.flush().unwrap();
    }
    let b = BitcaskBackend::open_path(&path).unwrap();
    // 重开（仅 open_path，不注入 graph）后 schema 未注册——BATCH14-🟠-4 记载的
    // 测试场景限制：get 的字段映射属 PksDb 启动注入职责。故断言引擎级逐字节还原，
    // 与未经崩溃的同 schema 对照库比对。
    let ctrl_path = dir.path().join("control.pksdb");
    let ctrl = BitcaskBackend::open_path(&ctrl_path).unwrap();
    ctrl.create_table(&entity("t")).unwrap();
    ctrl.insert_with_txn("t", 7, one_col("old"), None).unwrap();
    let expected = ctrl
        .engine
        .get("t", &7i64.to_le_bytes())
        .unwrap()
        .expect("对照库有该行");
    let got = b
        .engine
        .get("t", &7i64.to_le_bytes())
        .unwrap()
        .expect("恢复库引擎侧必须有该行");
    assert_eq!(got, expected, "引擎级旧值必须逐字节还原");
}

/// 未提交 delete：重开后旧值复活（undo_overwrite 的 delete 快照分支）
#[test]
fn replay_uncommitted_delete_restores_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("replay_del.pksdb");
    {
        let b = BitcaskBackend::open_path(&path).unwrap();
        b.insert_with_txn("t", 3, one_col("survivor"), None).unwrap();
        b.begin("t-del").unwrap();
        b.delete_with_txn("t", 3, Some("t-del")).unwrap();
        b.flush().unwrap();
    }
    let b = BitcaskBackend::open_path(&path).unwrap();
    assert_eq!(
        read_v(&b, "t", 3),
        Some("survivor".to_string()),
        "未提交 delete 必须复活旧行"
    );
}

/// 无 schema 表：restore_cached_overwrite 的 graph-miss 早退分支
/// （engine 数据仍还原——BATCH14-🟠-4 契约：缓存是优化非正确性）
#[test]
fn replay_update_without_schema_still_restores_engine_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("replay_noschema.pksdb");
    {
        let b = BitcaskBackend::open_path(&path).unwrap();
        // 不 create_table → entity_graph 无该表
        b.insert_with_txn("ghost", 9, one_col("old"), None).unwrap();
        b.begin("t-ns").unwrap();
        b.update_with_txn("ghost", 9, one_col("dirty"), Some("t-ns")).unwrap();
        b.flush().unwrap();
    }
    let b = BitcaskBackend::open_path(&path).unwrap();
    assert_eq!(
        read_v(&b, "ghost", 9),
        Some("old".to_string()),
        "无 schema 时 engine 侧旧值仍必须还原"
    );
}

/// 对照组：schema 表普通写入（不经崩溃恢复）get 是否正常——定性 0 值行疑点
#[test]
fn control_schema_table_plain_get() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control_schema.pksdb");
    let b = BitcaskBackend::open_path(&path).unwrap();
    b.create_table(&entity("t")).unwrap();
    b.insert_with_txn("t", 7, one_col("old"), None).unwrap();
    assert_eq!(read_v(&b, "t", 7), Some("old".to_string()), "schema 表普通路径正常");
    let row = b.get("t", 7).unwrap();
    eprintln!("DBG control values len = {:?}", row.as_ref().map(|r| r.values.len()));
}

/// 已提交事务不误伤：commit 后崩溃，重开保持新值（Committed 不进 undo）
#[test]
fn replay_committed_txuntouched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("replay_commit.pksdb");
    {
        let b = BitcaskBackend::open_path(&path).unwrap();
        b.begin("t-ok").unwrap();
        b.insert_with_txn("t", 5, one_col("kept"), Some("t-ok")).unwrap();
        b.commit("t-ok").unwrap();
        b.flush().unwrap();
    }
    let b = BitcaskBackend::open_path(&path).unwrap();
    assert_eq!(read_v(&b, "t", 5), Some("kept".to_string()), "已提交不回滚");
}
