//! src/executor/backup_ops.rs 覆盖率驱动测试
//!
//! backup_ops.rs 实现 execute_backup / execute_restore（pub 方法），核心二进制
//! 读写原语由 backup_helpers.rs 提供（已由 backup_helpers_coverage_tests 覆盖）。
//! 本文件聚焦 backup_ops 特有路径：
//! - execute_backup 响应的 v3 统计字段（kg_triples / text_tables / graph_edges）
//! - execute_restore 响应的 v3 恢复字段
//! - backup 覆盖已存在文件
//! - 连续 backup 幂等性
//! - restore 后表数量一致

use pks_db::PksDb;
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;

/// super_admin 身份执行（S23.0 fail-closed：anonymous DML 被拒，测试需显式身份）。
fn exec_admin<R>(f: impl FnOnce() -> R) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("backup-test")), None, f)
}
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, RequestMeta};
use serde_json::json;

// =========================================================================
// 辅助函数（与 backup_helpers_coverage_tests 同模式，独立避免跨文件耦合）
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
        .prefix("pksbkt-")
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

fn setup_db_with_tables() -> PksDb {
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    for name in ["events", "users"] {
        let entity = EntityDef {
            table_name: name.to_string(),
        cluster_by: None,
            fields: vec![
                FieldDef {
                    name: "id".to_string(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "payload".to_string(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        db.create_table(entity).expect("创建表失败");
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: name.into(),
            data: json!({ "payload": format!("data-{}", name) }),
            ..Default::default()
        };
        exec_admin(|| db.execute(&req)).expect("insert 失败");
    }
    db
}

/// 意图闸门放行版 Backup（meta.why 声明 + 内部确认重放）。
///
/// plan37 S2 后 confirm 通道已删，唯一确认链 = meta.why 首发 →
/// pending_confirmation + confirm_token → 原 token 重放。测试辅助函数
/// 内完成两跳，模拟已确认客户端。
fn confirmed_backup(db: &PksDb, path: &str) -> DsqpRequest {
    let first = DsqpRequest {
        operation: DsqpOperation::Backup,
        backup_path: Some(path.to_string()),
        meta: Some(RequestMeta {
            why: Some("nightly_backup".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let pending = exec_admin(|| db.execute(&first)).expect("backup 首发应返回 pending");
    let token = pending
        .confirm_token
        .clone()
        .expect("pending 响应必须携带 confirm_token");
    DsqpRequest {
        operation: DsqpOperation::Backup,
        backup_path: Some(path.to_string()),
        meta: Some(RequestMeta {
            why: Some("nightly_backup".into()),
            confirm_token: Some(token),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// 同上，Restore 版。
fn confirmed_restore(db: &PksDb, path: &str) -> DsqpRequest {
    let first = DsqpRequest {
        operation: DsqpOperation::Restore,
        backup_path: Some(path.to_string()),
        meta: Some(RequestMeta {
            why: Some("disaster_recovery".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let pending = exec_admin(|| db.execute(&first)).expect("restore 首发应返回 pending");
    let token = pending
        .confirm_token
        .clone()
        .expect("pending 响应必须携带 confirm_token");
    DsqpRequest {
        operation: DsqpOperation::Restore,
        backup_path: Some(path.to_string()),
        meta: Some(RequestMeta {
            why: Some("disaster_recovery".into()),
            confirm_token: Some(token),
            ..Default::default()
        }),
        ..Default::default()
    }
}

// =========================================================================
// execute_backup 响应格式 — v3 统计字段
// =========================================================================

/// backup 响应必须包含 v3 扩展段统计字段（kg_triples/text_tables/graph_edges），
/// 即使数据库无 KG/TextIndex/GraphIndex 数据，字段也应存在且为 0。
#[test]
fn backup_response_contains_v3_stats_fields() {
    // Arrange
    let tmp = setup_tmp();
    let path = rel_path(&tmp, "v3.pksb");
    let db = setup_db_with_tables();

    // Act
    let resp = exec_admin(|| db.execute(&confirmed_backup(&db, &path))).expect("backup 失败");

    // Assert — v3 字段必须存在
    assert_eq!(resp.status, "success");
    assert!(
        !resp.data[0]["kg_triples"].is_null(),
        "kg_triples 字段必须存在"
    );
    assert!(
        !resp.data[0]["text_tables"].is_null(),
        "text_tables 字段必须存在"
    );
    assert!(
        !resp.data[0]["graph_edges"].is_null(),
        "graph_edges 字段必须存在"
    );
    // 无 KG 数据时 v3 字段应为 0
    assert_eq!(resp.data[0]["kg_triples"].as_u64(), Some(0));
}

// =========================================================================
// execute_restore 响应格式 — v3 恢复字段
// =========================================================================

/// restore 响应必须包含 v3 恢复统计字段。
#[test]
fn restore_response_contains_v3_recovery_fields() {
    // Arrange — 先 backup
    let tmp = setup_tmp();
    let path = rel_path(&tmp, "restore-v3.pksb");
    let src = setup_db_with_tables();
    exec_admin(|| src.execute(&confirmed_backup(&src, &path))).expect("backup 失败");

    // Act — 新实例 restore
    let dst = PksDb::open_memory().expect("打开目标库失败");
    let resp = exec_admin(|| dst
        .execute(&confirmed_restore(&dst, &path)))
        .expect("restore 失败");

    // Assert — v3 恢复字段必须存在
    assert_eq!(resp.status, "success");
    assert!(
        !resp.data[0]["kg_triples"].is_null(),
        "kg_triples 字段必须存在"
    );
    assert!(
        !resp.data[0]["text_tables_rebuilt"].is_null(),
        "text_tables_rebuilt 字段必须存在"
    );
    assert!(
        !resp.data[0]["graph_edges"].is_null(),
        "graph_edges 字段必须存在"
    );
}

// =========================================================================
// backup 覆盖 + 幂等性
// =========================================================================

/// backup 到已存在文件应成功覆盖（tmp + rename 原子替换路径）。
#[test]
fn backup_overwrites_existing_file() {
    // Arrange — 预写一个旧文件
    let tmp = setup_tmp();
    let path = rel_path(&tmp, "overwrite.pksb");
    std::fs::write(&path, b"OLD CONTENT").expect("预写旧文件失败");
    let db = setup_db_with_tables();

    // Act — backup 应覆盖旧文件
    let resp = exec_admin(|| db.execute(&confirmed_backup(&db, &path))).expect("backup 失败");

    // Assert — 新文件以 PKSB 开头，旧内容已被替换
    assert_eq!(resp.status, "success");
    let content = std::fs::read(&path).expect("读取覆盖后文件失败");
    assert!(content.len() > 32, "覆盖后文件应大于旧文件 + checksum");
    assert_eq!(&content[0..4], b"PKSB", "新文件应以 PKSB 开头");
}

/// 连续两次 backup 应产生一致的统计（表数/向量数/KV 行数幂等）。
#[test]
fn backup_is_idempotent_across_runs() {
    // Arrange
    let tmp = setup_tmp();
    let path1 = rel_path(&tmp, "idem-1.pksb");
    let path2 = rel_path(&tmp, "idem-2.pksb");
    let db = setup_db_with_tables();

    // Act — 连续两次 backup
    let resp1 = exec_admin(|| db
        .execute(&confirmed_backup(&db, &path1)))
        .expect("第一次 backup 失败");
    let resp2 = exec_admin(|| db
        .execute(&confirmed_backup(&db, &path2)))
        .expect("第二次 backup 失败");

    // Assert — 关键统计字段一致（表数/向量数/KV 行数/entities）
    assert_eq!(resp1.data[0]["tables"], resp2.data[0]["tables"]);
    assert_eq!(resp1.data[0]["vectors"], resp2.data[0]["vectors"]);
    assert_eq!(resp1.data[0]["kv_rows"], resp2.data[0]["kv_rows"]);
    assert_eq!(resp1.data[0]["entities"], resp2.data[0]["entities"]);
}

// =========================================================================
// restore 数据完整性
// =========================================================================

/// backup 两个表后 restore，恢复的表数量应与原始一致。
#[test]
fn restore_preserves_table_count() {
    // Arrange
    let tmp = setup_tmp();
    let path = rel_path(&tmp, "tables.pksb");
    let src = setup_db_with_tables();
    let src_tables = src.list_tables().len();
    exec_admin(|| src.execute(&confirmed_backup(&src, &path))).expect("backup 失败");

    // Act
    let dst = PksDb::open_memory().expect("打开目标库失败");
    let resp = exec_admin(|| dst
        .execute(&confirmed_restore(&dst, &path)))
        .expect("restore 失败");

    // Assert — 恢复后表数量应与原始一致
    assert_eq!(resp.status, "success");
    let dst_tables = dst.list_tables().len();
    assert_eq!(
        src_tables, dst_tables,
        "restore 后表数量应一致：原始 {} vs 恢复 {}",
        src_tables, dst_tables
    );
}

/// restore 后响应中的 kv_rows 应反映恢复的行数（≥ 2 表 × 1 行 = 2）。
#[test]
fn restore_reports_kv_rows_count() {
    // Arrange
    let tmp = setup_tmp();
    let path = rel_path(&tmp, "kvcount.pksb");
    let src = setup_db_with_tables();
    exec_admin(|| src.execute(&confirmed_backup(&src, &path))).expect("backup 失败");

    // Act
    let dst = PksDb::open_memory().expect("打开目标库失败");
    let resp = exec_admin(|| dst
        .execute(&confirmed_restore(&dst, &path)))
        .expect("restore 失败");

    // Assert — 2 表各 1 行数据，kv_rows 应 ≥ 2
    let kv = resp.data[0]["kv_rows"].as_u64().expect("kv_rows 应为数值");
    assert!(kv >= 2, "应恢复至少 2 行 KV（2 表 × 1 行），实际: {}", kv);
}
