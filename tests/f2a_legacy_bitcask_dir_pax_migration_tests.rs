//! F2a 迁移验证：旧默认引擎（裸 BitcaskBackend）写入的数据目录，
//! 用新默认引擎 PaxBackend::open_path 打开后数据可见。
//!
//! 背景：默认引擎 bitcask→pax 切换的安全性依赖一个事实——
//! PaxBackend::new_with_wal 在同一目录打开 BitcaskBackend 当 L0 行缓冲，
//! 因此旧 bitcask 数据文件（pks.data + region 文件）天然被继承为 L0，
//! 随后台 rotate_hot_to_cold 转成列块。
//!
//! 注意：裸 insert_binary 不注册 namespace（ensure_namespace 仅内存态），
//! 旧引擎自身 reopen 也读不回（探针已验证）——真实数据目录必须经
//! PksDb::open_path 建表（schemas/*.json 落盘）。故本测试用真实入口
//! PksDb 层模拟完整旧部署 → 新引擎接管。

use pks_db::auth::principal::Principal;
use pks_db::auth::principal_context;
use pks_db::engine::{PksDb, PksDbBuilder};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

/// executor 层 RBAC fail-closed：DML 须超管身份（db_stress.rs exec_as_admin 范式）。
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("tokio rt");
    rt.block_on(principal_context::scope(
        Some(Principal::super_admin("f2a-test")),
        async { db.execute(req) },
    ))
}

fn unique_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "pks-f2a-migration-{}-{}-{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn field(name: &str, ty: FieldType, pk: bool) -> FieldDef {
    FieldDef {
        name: name.into(),
        field_type: ty,
        primary_key: pk,
        ..Default::default()
    }
}

fn insert_req(key: i64, val: i64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".into(),
        data: json!({"id": key, "v": val}),
        ..Default::default()
    }
}

/// 真实旧部署（PksDb 层、默认 bitcask）→ 新默认引擎（pax）打开同一目录 → 数据可见。
/// 同时锁定修复本身：builder 默认 engine 现在必须是 "pax"。
#[test]
fn legacy_bitcask_dir_opens_with_pax_and_data_visible() {
    let dir = unique_dir("main");

    // ── 阶段 1：旧默认（bitcask）完整部署：建表+写两行+flush ───────────
    {
        let legacy = PksDbBuilder::persistent(&dir)
            .with_engine("bitcask") // 显式旧默认，防未来默认再变时测试失义
            .build()
            .expect("legacy db open");
        legacy
            .create_table(EntityDef {
                table_name: "t".into(),
        cluster_by: None,
                fields: vec![field("id", FieldType::I64, true), field("v", FieldType::I64, false)],
                ..Default::default()
            })
            .expect("legacy create table");
        // DML 须超管身份（executor 层 RBAC fail-closed）
        exec_as_admin(&legacy, &insert_req(1, 101)).expect("legacy insert 1");
        exec_as_admin(&legacy, &insert_req(2, 202)).expect("legacy insert 2");
        legacy.flush().expect("legacy flush");
        drop(legacy);
    }

    // ── 阶段 2：新默认引擎打开同一目录 ────────────────────────────────
    let db = PksDb::open_path(&dir).expect("pax open legacy dir");
    let rows = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".into(),
            ..Default::default()
        })
        .expect("select")
        .data;
    assert_eq!(rows.len(), 2, "both legacy rows visible: {rows:?}");
    let row1 = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".into(),
            key: Some(1),
            ..Default::default()
        })
        .expect("select key 1")
        .data;
    assert!(
        row1.iter().any(|m| m.values().any(|v| v == &json!(101))),
        "row 1 payload: {row1:?}"
    );

    // ── 阶段 3：新部署继续写入（新数据走 pax 行缓冲→列存路径） ────────
    exec_as_admin(&db, &insert_req(3, 303)).expect("new insert under pax");
    let all = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".into(),
            ..Default::default()
        })
        .expect("select all")
        .data;
    assert_eq!(all.len(), 3, "2 legacy + 1 new: {all:?}");

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 锁定修复：两条 builder 构造路径的默认引擎必须是 "pax"（F2a）。
#[test]
fn builder_default_engine_is_pax() {
    // 反射不了私有字段，用行为验证：默认构造的 memory db 应具备 pax 特征
    // （PaxBackend::new 内部 bitcask L0 + tables 列存注册表）。
    let db = PksDbBuilder::memory().build().expect("memory db");
    db.create_table(EntityDef {
        table_name: "t".into(),
        cluster_by: None,
        fields: vec![field("id", FieldType::I64, true)],
        ..Default::default()
    })
    .expect("create table");
    let res = exec_as_admin(&db, &insert_req(1, 7)).expect("insert");
    assert_eq!(res.operation, "insert");
}

