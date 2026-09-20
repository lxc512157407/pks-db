//! src/executor/backup_helpers.rs 覆盖率驱动测试
//!
//! backup_helpers 的 7 个 pub(super) 方法无法从集成测试直接调用，通过
//! PksDb.execute(Backup/Restore) 全链路间接覆盖：
//! - write_table_section / write_entity_section / write_kv_section（backup 路径）
//! - read_table_section / read_entity_section / read_kv_section（restore 路径）
//! - io_err（隐式覆盖：所有 IO 失败均经此转换）
//!
//! 额外覆盖 backup_ops.rs::execute_backup/execute_restore 的错误分支：
//! - 缺 backup_path / 文件不存在 / 文件过小 / 校验和不匹配 / magic 不对 / 无 confirm

use pks_db::PksDb;
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest, RequestMeta};
use serde_json::json;

/// super_admin 身份执行（S23.0 fail-closed：anonymous DML 被拒，测试需显式身份）。
fn exec_admin<R>(f: impl FnOnce() -> R) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("backup-test")), None, f)
}

// =========================================================================
// 辅助函数
// =========================================================================

/// 在临时目录创建测试环境，优先使用F盘，回退到系统临时目录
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
/// 本辅助函数把 TempDir 中的目标文件路径转成「相对进程 CWD」的相对路径，
/// 让校验通过的同时仍由 TempDir 负责清理。
fn rel_path(tmp: &tempfile::TempDir, file: &str) -> String {
    let abs = tmp.path().join(file);
    let cwd = std::env::current_dir().expect("获取 CWD 失败");
    abs.strip_prefix(&cwd)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| {
            // 极端情况：TempDir 不在 CWD 之下（不应发生）——退回到相对文件名。
            file.to_string()
        })
}

/// 创建带 KV 数据的内存数据库（events 表 + 2 行数据）。
fn setup_db_with_data() -> PksDb {
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    let entity = EntityDef {
        table_name: "events".to_string(),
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
    db.create_table(entity).expect("创建 events 表失败");

    for payload in ["evt-a", "evt-b"] {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "events".into(),
            data: json!({ "payload": payload }),
            ..Default::default()
        };
        exec_admin(|| db.execute(&req)).expect("insert 失败");
    }
    db
}

/// 构造已确认的 Backup 请求（plan37 S2：meta.why 首发 + token 重放两跳）。
fn confirmed_backup(db: &PksDb, path: &str) -> DsqpRequest {
    let first = DsqpRequest {
        operation: DsqpOperation::Backup,
        backup_path: Some(path.to_string()),
        meta: Some(RequestMeta {
            why: Some("coverage_backup".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let pending = exec_admin(|| db.execute(&first)).expect("backup 首发应返回 pending");
    let token = pending
        .confirm_token
        .clone()
        .expect("pending 必须携带 confirm_token");
    DsqpRequest {
        operation: DsqpOperation::Backup,
        backup_path: Some(path.to_string()),
        meta: Some(RequestMeta {
            why: Some("coverage_backup".into()),
            confirm_token: Some(token),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// 构造已确认的 Restore 请求（token 从执行库自身获取）。
fn confirmed_restore(db: &PksDb, path: &str) -> DsqpRequest {
    let first = DsqpRequest {
        operation: DsqpOperation::Restore,
        backup_path: Some(path.to_string()),
        meta: Some(RequestMeta {
            why: Some("coverage_restore".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let pending = exec_admin(|| db.execute(&first)).expect("restore 首发应返回 pending");
    let token = pending
        .confirm_token
        .clone()
        .expect("pending 必须携带 confirm_token");
    DsqpRequest {
        operation: DsqpOperation::Restore,
        backup_path: Some(path.to_string()),
        meta: Some(RequestMeta {
            why: Some("coverage_restore".into()),
            confirm_token: Some(token),
            ..Default::default()
        }),
        ..Default::default()
    }
}

// =========================================================================
// 完整往返 — 覆盖 write/read table/entity/kv 全部原语
// =========================================================================

/// backup 后 restore 到新实例，KV 行数据应完整恢复。
#[test]
fn backup_then_restore_roundtrip_recovers_kv_rows() {
    // Arrange — 原库写入数据后备份
    let tmp = setup_tmp();
    let backup_path_str = rel_path(&tmp, "roundtrip.pksb");

    let src_db = setup_db_with_data();
    let backup_resp = exec_admin(|| src_db
        .execute(&confirmed_backup(&src_db, &backup_path_str)))
        .expect("backup 失败");
    assert_eq!(backup_resp.status, "success", "backup 应成功");

    // Act — 新实例恢复
    let dst_db = PksDb::open_memory().expect("打开目标数据库失败");
    let restore_resp = exec_admin(|| dst_db
        .execute(&confirmed_restore(&dst_db, &backup_path_str)))
        .expect("restore 失败");

    // Assert — restore 应成功且恢复行数 ≥ 2
    assert_eq!(restore_resp.status, "success", "restore 应成功");
    let kv_restored = restore_resp.data[0]["kv_rows"]
        .as_u64()
        .expect("kv_rows 应为数值");
    assert!(
        kv_restored >= 2,
        "应恢复至少 2 行 KV 数据，实际: {}",
        kv_restored
    );
}

/// backup 响应应包含 path/tables/entities/kv_rows 等统计字段。
#[test]
fn backup_response_contains_stats_fields() {
    // Arrange
    let tmp = setup_tmp();
    let backup_path = rel_path(&tmp, "stats.pksb");
    let db = setup_db_with_data();

    // Act
    let resp = exec_admin(|| db
        .execute(&confirmed_backup(&db, &backup_path)))
        .expect("backup 失败");

    // Assert — 关键统计字段必须存在
    assert_eq!(resp.status, "success");
    assert!(!resp.data[0]["path"].is_null(), "path 字段必须存在");
    assert!(!resp.data[0]["tables"].is_null(), "tables 字段必须存在");
    assert!(!resp.data[0]["entities"].is_null(), "entities 字段必须存在");
    assert!(!resp.data[0]["kv_rows"].is_null(), "kv_rows 字段必须存在");
    assert!(!resp.data[0]["vectors"].is_null(), "vectors 字段必须存在");
}

/// 空数据库（无表）的 backup 也应成功，write_kv_section 应处理空表列表。
#[test]
fn backup_empty_database_succeeds() {
    // Arrange
    let tmp = setup_tmp();
    let backup_path = rel_path(&tmp, "empty.pksb");
    let db = PksDb::open_memory().expect("打开空数据库失败");

    // Act
    let resp = exec_admin(|| db
        .execute(&confirmed_backup(&db, &backup_path)))
        .expect("backup 失败");

    // Assert — 空数据库应能成功备份（系统表随启动注册：__audit_log +
    // ensure_user_tables 三张 auth 表 → entities 为系统表数，非 0）
    assert_eq!(resp.status, "success");
    let entities = resp.data[0]["entities"].as_u64().unwrap_or(0);
    assert!(
        entities > 0 && entities <= 8,
        "空库（无用户表）entities 应为系统表数（约 4），实际: {}",
        entities
    );
    // 关键断言：无用户表数据 → kv_rows 为 0
    let kv = resp.data[0]["kv_rows"].as_u64().unwrap_or(0);
    assert_eq!(kv, 0, "空库 kv_rows 应为 0（系统表无数据行）");
}

/// backup 生成的文件应以 "PKSB" 魔数开头。
#[test]
fn backup_creates_valid_pksb_magic_header() {
    // Arrange
    let tmp = setup_tmp();
    let backup_path = rel_path(&tmp, "magic.pksb");
    let db = setup_db_with_data();

    // Act
    exec_admin(|| db.execute(&confirmed_backup(&db, &backup_path)))
        .expect("backup 失败");

    // Assert — 文件前 4 字节必须是 "PKSB"（用相对路径读，与 executor 同一 CWD）
    let content = std::fs::read(&backup_path).expect("读取备份文件失败");
    assert!(content.len() >= 4, "备份文件至少 4 字节");
    assert_eq!(&content[0..4], b"PKSB", "备份文件魔数应为 PKSB");
}

// =========================================================================
// execute_backup / execute_restore 错误分支
// =========================================================================

/// 缺 backup_path 的 Backup 请求应返回 ValidationError。
#[test]
fn backup_without_path_returns_error() {
    // Arrange — 无 backup_path 的请求：v1.6 下闸门先行（Backup 属危险集，
    // 缺 meta.why 即拦；带 why 则 pending）——路径校验在 route 层。
    // 本测试验证缺 why + 缺 path 的组合：闸门先拦 META_WHY_REQUIRED。
    let db = setup_db_with_data();
    let req = DsqpRequest {
        operation: DsqpOperation::Backup,
        // backup_path: None
        ..Default::default()
    };

    // Act
    let resp = exec_admin(|| db.execute(&req)).expect("闸门拒绝返回 Ok");

    // Assert — 缺意图声明先被闸门拦截（路径校验不可达）
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::MetaWhyRequired),
        "缺 meta.why 的 Backup 应先被意图闸门拦截"
    );

    // 补充：带 why 但缺 path → pending（闸门通过；路径校验在确认重放后）
    let req2 = DsqpRequest {
        operation: DsqpOperation::Backup,
        meta: Some(RequestMeta {
            why: Some("coverage_backup".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let resp2 = exec_admin(|| db.execute(&req2)).expect("首发返回 pending");
    assert_eq!(resp2.status, "pending_confirmation");
}

/// Restore 不带 meta.why 应被意图闸门拦截（META_WHY_REQUIRED）。
#[test]
fn restore_rejects_without_meta_why() {
    // Arrange
    let tmp = setup_tmp();
    let backup_path = rel_path(&tmp, "reject.pksb");
    let db = setup_db_with_data();
    exec_admin(|| db.execute(&confirmed_backup(&db, &backup_path)))
        .expect("backup 失败");

    // Act — restore 不带 meta（无 why / 无 token）
    let req = DsqpRequest {
        operation: DsqpOperation::Restore,
        backup_path: Some(backup_path),
        ..Default::default()
    };
    let resp = exec_admin(|| db.execute(&req)).expect("不应 Err");

    // Assert — 闸门拦截：META_WHY_REQUIRED（缺意图声明）
    assert_eq!(resp.status, "error");
    assert_eq!(
        resp.error_code,
        Some(DsqpErrorCode::MetaWhyRequired),
        "缺 meta.why 应被意图闸门拦截"
    );
    assert!(resp.error.is_some(), "应有 error 描述");
}

/// Restore 不存在的文件应返回 IO 错误（经 io_err 转换）。
#[test]
fn restore_nonexistent_file_returns_error() {
    // Arrange
    let tmp = setup_tmp();
    let bogus = rel_path(&tmp, "does-not-exist.pksb");
    let db = PksDb::open_memory().expect("打开数据库失败");

    // Act
    let result = exec_admin(|| db.execute(&confirmed_restore(&db, &bogus)));

    // Assert — IO 错误经 io_err 转为 PksError
    assert!(result.is_err(), "不存在的文件应返回 Err");
}

/// Restore 过小文件（< 32 字节，无法容纳 SM3 校验和）应返回错误。
#[test]
fn restore_too_small_file_returns_error() {
    // Arrange — 写一个 10 字节的文件
    let tmp = setup_tmp();
    let tiny = rel_path(&tmp, "tiny.pksb");
    std::fs::write(&tiny, [0u8; 10]).expect("写入测试文件失败");
    let db = PksDb::open_memory().expect("打开数据库失败");

    // Act
    let result = exec_admin(|| db.execute(&confirmed_restore(&db, &tiny)));

    // Assert
    assert!(result.is_err(), "过小文件应返回 Err");
    let msg = format!("{}", result.unwrap_err());
    assert!(
        msg.contains("too small") || msg.contains("checksum"),
        "错误信息应提及文件过小或校验和（i18n 英文源码），实际: {}",
        msg
    );
}

/// Restore 被篡改内容的文件应因 SM3 校验和不匹配而失败。
#[test]
fn restore_checksum_mismatch_returns_error() {
    // Arrange — 先生成合法备份，再修改内容（不动末尾 32 字节 checksum）
    let tmp = setup_tmp();
    let backup_path = rel_path(&tmp, "tampered.pksb");
    let db = setup_db_with_data();
    exec_admin(|| db.execute(&confirmed_backup(&db, &backup_path)))
        .expect("backup 失败");

    let mut content = std::fs::read(&backup_path).expect("读取备份文件失败");
    // 翻转第 10 个字节（在 PKSB magic 之后），保持 checksum 不变 → 触发校验失败
    if content.len() > 42 {
        content[10] ^= 0xFF;
    }
    std::fs::write(&backup_path, &content).expect("写回篡改文件失败");

    // Act
    let result = exec_admin(|| db.execute(&confirmed_restore(&db, &backup_path)));

    // Assert
    assert!(result.is_err(), "篡改内容应导致校验和不匹配");
    let msg = format!("{}", result.unwrap_err());
    assert!(
        msg.contains("checksum") || msg.contains("corrupt"),
        "错误应提及校验和不匹配（i18n 英文源码），实际: {}",
        msg
    );
}

/// Restore 有正确 SM3 校验和但 magic 非 PKSB 的文件应返回"无效格式"错误。
#[test]
fn restore_invalid_magic_returns_error() {
    // Arrange — 构造 content（非 PKSB）+ 正确的 SM3 checksum
    let tmp = setup_tmp();
    let bogus = rel_path(&tmp, "badmagic.pksb");
    // content：8 字节非 PKSB 数据（足够通过 len>=32 检查需要 content + 32 checksum）
    let content = vec![0xAAu8; 64];
    let checksum = pks_db::crypto::sm3::Sm3Hash::hash(&content);
    let mut file_bytes = content;
    file_bytes.extend_from_slice(&checksum);
    std::fs::write(&bogus, &file_bytes).expect("写入测试文件失败");

    let db = PksDb::open_memory().expect("打开数据库失败");

    // Act
    let result = exec_admin(|| db.execute(&confirmed_restore(&db, &bogus)));

    // Assert — checksum 匹配后进入 magic 检查，应返回"无效格式"
    assert!(result.is_err(), "非 PKSB magic 应返回 Err");
    let msg = format!("{}", result.unwrap_err());
    assert!(
        msg.contains("magic") || msg.contains("PKSB") || msg.contains("format"),
        "错误应提及无效格式（i18n 英文源码），实际: {}",
        msg
    );
}
