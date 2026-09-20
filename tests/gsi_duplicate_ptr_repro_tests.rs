//! J2 审计发现 G1/G6 复现测试（2026-08-20，读路径旅程）。
//!
//! G1（GSI 同值字段重复 ptr → SELECT 返回重复行）：
//! - update.rs `collect_autocommit_updated`（自动提交 Update）`gsi_update` 无先
//!   `gsi_remove`（update.rs:329-331），条件 needs_index_rebuild=true。
//! - transaction.rs `rebuild_index_for_write`（显式事务 COMMIT）Insert/Update 同样
//!   只有 `gsi_update`（transaction.rs:413/441），注释宣称"先清旧索引值再重建"
//!   对 GSI 不成立（只清 vec/text）。
//! - equality.rs `insert` 无查重 → 同 (field,value,ptr) 重复压栈；
//!   probe_gsi 按 ptr 逐个 storage.get → 同一行多次返回。
//! - 触发条件：表已有辅助索引（vec/text/embed 任一）。可靠触发器 = entity
//!   `embed: true` 字段（从 entity def 判定，不依赖运行时注册表时序）。
//!
//! G6（冷表 $vector insert 静默丢向量）：
//! - insert.rs `finalize_auto_commit_insert`（insert.rs:273）用
//!   `table_has_secondary_indexes` 门控 `rebuild_insert_secondary_indexes`，
//!   而 vector store 只能由门内的 `index_vector_if_present` 创建
//!   （entry().or_insert_with，index_ops.rs:73-75）——鸡生蛋：
//!   无 embed 字段、无 text 索引的冷表，首批带 `$vector` 的 insert 不建
//!   store、向量不入库，写返回 success，之后 VectorSearch/VectorRangeSearch
//!   永远空结果（无存储层回退，search_ops.rs:60-74 直接返回空）。

use pks_db::auth::principal::Principal;
use pks_db::auth::principal_context;
use pks_db::engine::{PksDb, PksDbBuilder};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

fn exec_as_admin(
    db: &PksDb,
    req: &DsqpRequest,
) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("tokio rt");
    rt.block_on(principal_context::scope(
        Some(Principal::super_admin("gsi-repro")),
        async { db.execute(req) },
    ))
}

fn field(name: &str, ty: FieldType, pk: bool) -> FieldDef {
    FieldDef {
        name: name.into(),
        field_type: ty,
        primary_key: pk,
        ..Default::default()
    }
}

fn embed_field(name: &str) -> FieldDef {
    FieldDef {
        name: name.into(),
        field_type: FieldType::String,
        embed: true,
        ..Default::default()
    }
}

fn make_table(db: &PksDb, embed: bool) {
    let content = if embed {
        embed_field("content")
    } else {
        field("content", FieldType::String, false)
    };
    db.create_table(EntityDef {
        table_name: "t".into(),
        cluster_by: None,
        fields: vec![
            field("id", FieldType::I64, true),
            field("status", FieldType::String, false),
            field("payload", FieldType::String, false),
            content,
        ],
        ..Default::default()
    })
    .expect("create table");
}

fn insert_row(db: &PksDb, key: i64, status: &str, payload: &str, content: &str) {
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".into(),
        data: json!({"id": key, "status": status, "payload": payload, "content": content}),
        ..Default::default()
    };
    let resp = exec_as_admin(db, &insert).expect("insert ok");
    assert!(resp.error.is_none(), "insert 报错: {:?}", resp.error);
}

fn select_by_status(db: &PksDb, status: &str) -> usize {
    let mut filters = HashMap::new();
    filters.insert("status".to_string(), json!(status));
    let resp = exec_as_admin(
        db,
        &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".into(),
            filters,
            ..Default::default()
        },
    )
    .expect("select ok");
    assert!(resp.error.is_none(), "select 不应报错: {:?}", resp.error);
    resp.data.len()
}

fn update_payload(db: &PksDb, key: i64, payload: &str) {
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(key));
    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "t".into(),
        filters,
        data: json!({"payload": payload}),
        ..Default::default()
    };
    let resp = exec_as_admin(db, &update).expect("update ok");
    assert!(resp.error.is_none(), "update 报错: {:?}", resp.error);
}

// ─── G1：embed 表上 UPDATE 未变字段 → GSI 重复 ptr → SELECT 重复行 ───

/// 基线：单行等值查询恰好可见一次（embed 表，GSI 路径活跃）。
#[test]
fn g1_baseline_embed_table_single_row() {
    let db = PksDbBuilder::memory().build().expect("memory db");
    make_table(&db, true);
    insert_row(&db, 1, "active", "p1", "hello world");
    assert_eq!(select_by_status(&db, "active"), 1, "基线：单行应恰好可见一次");
}

/// G1 核心：UPDATE 只改 payload，status 值不变 → 预期仍恰好 1 行。
#[test]
fn g1_update_same_value_field_duplicates_row() {
    let db = PksDbBuilder::memory().build().expect("memory db");
    make_table(&db, true);
    insert_row(&db, 1, "active", "p1", "hello world");
    assert_eq!(select_by_status(&db, "active"), 1);

    update_payload(&db, 1, "p2");

    let n = select_by_status(&db, "active");
    assert_eq!(n, 1, "G1：UPDATE 后按未变字段查询出现重复行（实际 {} 行）", n);
}

/// G1 变体：值真实变化（active→idle）时旧条目残留，旧值查询应返回 0 行。
/// （残留本身由 G2 承载；本用例验证"变化后旧值不可见"这一正确性底线。）
#[test]
fn g1_update_changed_value_old_query_invisible() {
    let db = PksDbBuilder::memory().build().expect("memory db");
    make_table(&db, true);
    insert_row(&db, 1, "active", "p1", "hello world");

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));
    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "t".into(),
        filters,
        data: json!({"status": "idle"}),
        ..Default::default()
    };
    exec_as_admin(&db, &update).expect("update ok");

    assert_eq!(
        select_by_status(&db, "idle"),
        1,
        "新值应恰好可见一次（gsi_update 追加了新条目）"
    );
    assert_eq!(
        select_by_status(&db, "active"),
        0,
        "G1/G2：旧值条目未被 gsi_remove 清除，旧行复活（实际 >0 行）"
    );
}

// ─── G6：冷表（无 embed）$vector insert 静默丢向量 ───

/// 冷表首批 insert 带 $vector：写入返回 success，但向量永不可检索。
#[test]
fn g6_cold_table_vector_insert_silently_lost() {
    let db = PksDbBuilder::memory().build().expect("memory db");
    make_table(&db, false);

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".into(),
        data: json!({"id": 1, "status": "active", "payload": "p1", "content": "c1",
                     "$vector": [0.1, 0.2, 0.3]}),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &insert).expect("insert ok");
    assert!(resp.error.is_none(), "insert 报错: {:?}", resp.error);

    // 同一向量自查（距离 0），radius=1.0。向量已入库则应命中 1 行。
    let probe = DsqpRequest {
        operation: DsqpOperation::VectorRangeSearch,
        table: "t".into(),
        vector: Some(vec![0.1, 0.2, 0.3]),
        score_threshold: Some(1.0),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &probe).expect("probe ok");
    assert_eq!(
        resp.data.len(),
        1,
        "G6：冷表 $vector insert 后向量检索为空（向量静默丢失，实际 {} 行）",
        resp.data.len()
    );
}
