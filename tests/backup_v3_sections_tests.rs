//! src/executor/backup_v3_sections.rs 覆盖率驱动测试
//!
//! backup_v3_sections.rs 实现 v3 扩展段（KG / TextIndex / GraphIndex）的读写。
//! 所有方法均为 pub(super) 或私有，通过 execute_backup / execute_restore 全链路
//! 间接覆盖。本文件专门触发"有数据"路径：
//! - KG 三元组：execute_kg_add_triple → write_kg_section / read_kg_section
//! - GraphIndex 边：execute_graph_add_edge → write_graph_edges / read_graph_edges
//! - TextIndex：插入 content 字段数据自动建索引 → write_text_index_tables / rebuild_text_indexes

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

// =========================================================================
// 辅助函数
// =========================================================================

fn setup_tmp() -> tempfile::TempDir {
    // 尝试使用F盘（铁律：禁止 C 盘临时文件）
    let base = "F:/datachain/pks-db/target-amh/tmp";
    let base = if std::fs::create_dir_all(base).is_ok() {
        base.to_string()
    } else {
        // F盘不可用，回退到系统临时目录
        std::env::var("TEMP").unwrap_or_else(|_| "/tmp".to_string())
    };

    tempfile::Builder::new()
        .tempdir_in(&base)
        .expect("创建临时目录失败")
}

/// PROTO-002：backup_path 校验只允许相对路径（禁止驱动器前缀 / 绝对路径 / `..`）。
/// 把 TempDir 中的目标文件路径转成「相对进程 CWD」的相对路径，让校验通过。
fn rel_path(tmp: &tempfile::TempDir, file: &str) -> String {
    let abs = tmp.path().join(file);
    let cwd = std::env::current_dir().expect("获取 CWD 失败");
    abs.strip_prefix(&cwd)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| file.to_string())
}

fn confirmed_backup(path: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Backup,
        confirm: Some("yes".into()),
        backup_path: Some(path.to_string()),
        ..Default::default()
    }
}

fn confirmed_restore(path: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Restore,
        confirm: Some("yes".into()),
        backup_path: Some(path.to_string()),
        ..Default::default()
    }
}

/// 创建带单一文本字段表的数据库（用于 TextIndex 测试）。
fn db_with_text_table() -> PksDb {
    let db = PksDb::open_memory().expect("打开数据库失败");
    let entity = EntityDef {
        table_name: "docs".to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "content".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建 docs 表失败");
    // 插入带 content 字段的数据，触发 index_text_if_present 建立文本索引
    for text in ["Rust 内存安全", "异步编程模型", "所有权与借用"] {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "docs".into(),
            data: json!({ "content": text }),
            ..Default::default()
        };
        db.execute(&req).expect("insert 失败");
    }
    db
}

// =========================================================================
// KG 三元组段往返
// =========================================================================

/// 添加 KG 三元组后 backup，应在响应中体现 kg_triples > 0；
/// restore 到新实例后 kg_triples 也应 > 0。
#[test]
fn kg_triple_backup_restore_roundtrip() {
    // Arrange — 添加 KG 三元组
    let tmp = setup_tmp();
    let path = rel_path(&tmp, "kg.pksb");
    let db = PksDb::open_memory().expect("打开数据库失败");
    // KG 操作需要表存在（verify_entity_table）
    let entity = EntityDef {
        table_name: "kg_graph".to_string(),
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    db.create_table(entity).expect("创建 kg_graph 表失败");

    for (s, p, o) in [("Alice", "knows", "Bob"), ("Bob", "knows", "Carol")] {
        let req = DsqpRequest {
            operation: DsqpOperation::KgAddTriple,
            table: "kg_graph".into(),
            subject: Some(s.into()),
            predicate: Some(p.into()),
            object: Some(o.into()),
            ..Default::default()
        };
        db.execute(&req).expect("kg_add_triple 失败");
    }

    // Act — backup
    let backup_resp = db.execute(&confirmed_backup(&path)).expect("backup 失败");

    // Assert — backup 响应 kg_triples 应 ≥ 2
    let kg_in_backup = backup_resp.data[0]["kg_triples"]
        .as_u64()
        .expect("kg_triples 应为数值");
    assert!(
        kg_in_backup >= 2,
        "backup 应包含至少 2 条 KG 三元组，实际: {}",
        kg_in_backup
    );

    // Act — restore 到新实例
    let dst = PksDb::open_memory().expect("打开目标库失败");
    let restore_resp = dst
        .execute(&confirmed_restore(&path))
        .expect("restore 失败");

    // Assert — restore 恢复的 kg_triples 也应 ≥ 2
    let kg_in_restore = restore_resp.data[0]["kg_triples"]
        .as_u64()
        .expect("kg_triples 应为数值");
    assert!(
        kg_in_restore >= 2,
        "restore 应恢复至少 2 条 KG 三元组，实际: {}",
        kg_in_restore
    );
}

// =========================================================================
// GraphIndex 边段往返
// =========================================================================

/// 添加图流边后 backup，应在响应中体现 graph_edges > 0；
/// restore 到新实例后 graph_edges 也应 > 0。
#[test]
fn graph_edge_backup_restore_roundtrip() {
    // Arrange — 添加图流边
    let tmp = setup_tmp();
    let path = rel_path(&tmp, "graph.pksb");
    let db = PksDb::open_memory().expect("打开数据库失败");
    let entity = EntityDef {
        table_name: "graph_tbl".to_string(),
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    db.create_table(entity).expect("创建 graph_tbl 表失败");

    for (from, to) in [("node1", "node2"), ("node2", "node3"), ("node3", "node1")] {
        let req = DsqpRequest {
            operation: DsqpOperation::GraphAddEdge,
            table: "graph_tbl".into(),
            data: json!({ "from": from, "to": to, "weight": 1.5 }),
            ..Default::default()
        };
        db.execute(&req).expect("graph_add_edge 失败");
    }

    // Act — backup
    let backup_resp = db.execute(&confirmed_backup(&path)).expect("backup 失败");

    // Assert — graph_edges 应 ≥ 3（注意：heavy_edges 可能过滤部分边，至少应 > 0）
    let edges_in_backup = backup_resp.data[0]["graph_edges"]
        .as_u64()
        .expect("graph_edges 应为数值");
    assert!(
        edges_in_backup >= 1,
        "backup 应包含至少 1 条图流边，实际: {}",
        edges_in_backup
    );

    // Act — restore 到新实例
    let dst = PksDb::open_memory().expect("打开目标库失败");
    let restore_resp = dst
        .execute(&confirmed_restore(&path))
        .expect("restore 失败");

    // Assert — restore 恢复的 graph_edges 也应 > 0
    let edges_in_restore = restore_resp.data[0]["graph_edges"]
        .as_u64()
        .expect("graph_edges 应为数值");
    assert!(
        edges_in_restore >= 1,
        "restore 应恢复至少 1 条图流边，实际: {}",
        edges_in_restore
    );
}

// =========================================================================
// TextIndex 段往返
// =========================================================================

/// 插入带 content 字段的数据（自动建立文本索引）后 backup，
/// 应在响应中体现 text_tables > 0；restore 后应重建文本索引。
#[test]
fn text_index_backup_restore_roundtrip() {
    // Arrange — 创建带文本数据的表（insert 自动建立 TextIndex）
    let tmp = setup_tmp();
    let path = rel_path(&tmp, "text.pksb");
    let db = db_with_text_table();

    // Act — backup
    let backup_resp = db.execute(&confirmed_backup(&path)).expect("backup 失败");

    // Assert — text_tables 应 ≥ 1（docs 表有文本索引）
    let text_in_backup = backup_resp.data[0]["text_tables"]
        .as_u64()
        .expect("text_tables 应为数值");
    assert!(
        text_in_backup >= 1,
        "backup 应包含至少 1 个文本索引表，实际: {}",
        text_in_backup
    );

    // Act — restore 到新实例（rebuild_text_indexes 从 KV 行重建）
    let dst = PksDb::open_memory().expect("打开目标库失败");
    let restore_resp = dst
        .execute(&confirmed_restore(&path))
        .expect("restore 失败");

    // Assert — text_tables_rebuilt 应 ≥ 1
    let text_rebuilt = restore_resp.data[0]["text_tables_rebuilt"]
        .as_u64()
        .expect("text_tables_rebuilt 应为数值");
    assert!(
        text_rebuilt >= 1,
        "restore 应重建至少 1 个文本索引，实际: {}",
        text_rebuilt
    );
}
