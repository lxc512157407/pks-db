//! J3 审计发现 H1/H3/H5/H6 复现测试（2026-08-20，写路径旅程）。
//!
//! H1（显式事务 COMMIT 门控鸡生蛋——G6 的 txn 副本）：
//! - insert.rs `finalize_auto_commit_insert` 的 G6 修复只覆盖自动提交路径
//!   （显式事务 `return Ok(())` 提前返回，:262）。
//! - COMMIT 刷盘的 `flush_workspace_to_storage`（transaction.rs:266）用
//!   `table_needs_aux_index` 门控索引重建——只查运行时注册表 + embed 字段，
//!   没有 G6 的 `batch_has_index_fields` 补丁。冷表（无 embed、无已注册
//!   store）显式事务 insert 带 `$vector` → 索引收尾整体跳过 → 向量静默丢。
//!
//! H2（UPDATE 添加 $vector 字段门控缺口——G6 的 update 副本）：
//! - update.rs:69 `needs_index_rebuild = table_has_secondary_indexes(...)`，
//!   同样只查注册表。冷表 UPDATE SET $vector=... → 索引重建跳过 → 丢向量。
//!
//! H3（columnar insert 三缺口）：
//! - a: 未知列（不在 schema）静默丢弃——`build_validated_row` 只校验已知列，
//!   `insert_batch` 按 schema 取值（table.rs:189 `unwrap_or(Null)`），未知列
//!   无声消失；类型错却报错。校验不对称 = 数据静默丢。
//! - b: `inserted` 虚报原始行数——非对象行被 `Ok(None)` 跳过，响应用
//!   `rows_data.len()`（columnar_write.rs:152）。
//! - c: NOT NULL 失效——`nullable=false` 列缺失时不进校验分支（校验只查
//!   row 里有的列），insert_batch 写 Null。schema 声明失去意义。
//!
//! H5（显式事务 ttl 静默丢）：
//! - `finalize_auto_commit_insert` 只在自动提交路径注册 TTL（insert.rs:267）；
//!   PendingWrite 不携带 ttl，COMMIT 刷盘无人补注册 → 行落盘但永不过期。
//!
//! H6（DELETE 不反注册 TTL → 前世 TTL 误杀新行）：
//! - TtlManager::remove 全库 0 调用点。DELETE 删行后 TTL 条目残留，同 key
//!   复用（delete→insert 同 id）时新行被前世过期时间误杀——SELECT 变空。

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
        Some(Principal::super_admin("h-repro")),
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

/// 冷表：无 embed 字段（不触发 table_has_secondary_indexes 的 embed 分支）。
fn make_cold_table(db: &PksDb) {
    db.create_table(EntityDef {
        table_name: "t".into(),
        cluster_by: None,
        fields: vec![
            field("id", FieldType::I64, true),
            field("status", FieldType::String, false),
        ],
        ..Default::default()
    })
    .expect("create table");
}

fn vector_probe(db: &PksDb) -> usize {
    let probe = DsqpRequest {
        operation: DsqpOperation::VectorRangeSearch,
        table: "t".into(),
        vector: Some(vec![0.1, 0.2, 0.3]),
        score_threshold: Some(1.0),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &probe).expect("probe ok");
    assert!(resp.error.is_none(), "probe 不应报错: {:?}", resp.error);
    resp.data.len()
}

/// 显式事务：Begin → insert 带 $vector → Commit，返回 commit 响应。
fn txn_insert_vector_then_commit(db: &PksDb) {
    let begin = exec_as_admin(
        db,
        &DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "t".into(),
            ..Default::default()
        },
    )
    .expect("begin ok");
    let txn_id = begin.data[0]["transaction_id"]
        .as_str()
        .expect("transaction_id")
        .to_string();

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".into(),
        data: json!({"id": 1, "status": "active", "$vector": [0.1, 0.2, 0.3]}),
        via: HashMap::from([("transaction_id".to_string(), txn_id.clone())]),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &insert).expect("txn insert ok");
    assert!(resp.error.is_none(), "txn insert 报错: {:?}", resp.error);

    let commit = DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "t".into(),
        via: HashMap::from([("transaction_id".to_string(), txn_id.clone())]),
        data: json!({"transaction_id": txn_id.clone()}),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &commit).expect("commit ok");
    assert!(resp.error.is_none(), "commit 报错: {:?}", resp.error);
}

// ─── H1：冷表显式事务 insert 带 $vector → COMMIT 后向量静默丢 ───

#[test]
fn h1_txn_cold_table_vector_silently_lost() {
    let db = PksDbBuilder::memory().build().expect("memory db");
    make_cold_table(&db);

    txn_insert_vector_then_commit(&db);

    assert_eq!(
        vector_probe(&db),
        1,
        "H1：显式事务 COMMIT 后向量检索为空（table_needs_aux_index 门控漏 batch_has_index_fields，实际 {} 行）",
        vector_probe(&db)
    );
}

// ─── H2：冷表 UPDATE 添加 $vector 字段 → 索引重建跳过 → 丢向量 ───

#[test]
fn h2_update_add_vector_field_silently_lost() {
    let db = PksDbBuilder::memory().build().expect("memory db");
    make_cold_table(&db);

    // 先 insert 一行（不带 $vector）——冷表自动提交 insert 无索引字段，
    // 不建 store，符合预期。
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".into(),
        data: json!({"id": 1, "status": "active"}),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &insert).expect("insert ok");
    assert!(resp.error.is_none(), "insert 报错: {:?}", resp.error);

    // UPDATE 给该行加 $vector —— needs_index_rebuild=false → 重建跳过。
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));
    let update = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "t".into(),
        filters,
        data: json!({"$vector": [0.1, 0.2, 0.3]}),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &update).expect("update ok");
    assert!(resp.error.is_none(), "update 报错: {:?}", resp.error);

    assert_eq!(
        vector_probe(&db),
        1,
        "H2：UPDATE 添加 $vector 后向量检索为空（needs_index_rebuild 门控漏 data 含索引字段，实际 {} 行）",
        vector_probe(&db)
    );
}

// ─── H3：columnar insert 三缺口 ───

fn columnar_create(db: &PksDb, columns: serde_json::Value) {
    let req = DsqpRequest {
        operation: DsqpOperation::ColumnarCreate,
        table: "ct".into(),
        data: json!({"columns": columns}),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &req).expect("create ok");
    assert!(resp.error.is_none(), "create 报错: {:?}", resp.error);
}

fn columnar_insert(db: &PksDb, rows: serde_json::Value) -> pks_db::protocol::DsqpResponse {
    let req = DsqpRequest {
        operation: DsqpOperation::ColumnarInsert,
        table: "ct".into(),
        data: json!({"rows": rows}),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &req).expect("insert ok");
    resp
}

fn columnar_scan(db: &PksDb, column: &str) -> Vec<serde_json::Value> {
    let req = DsqpRequest {
        operation: DsqpOperation::ColumnarScan,
        table: "ct".into(),
        column: Some(column.to_string()),
        ..Default::default()
    };
    let resp = exec_as_admin(db, &req).expect("scan ok");
    assert!(resp.error.is_none(), "scan 报错: {:?}", resp.error);
    resp.data
        .into_iter()
        .map(|row| serde_json::to_value(row).unwrap_or(serde_json::Value::Null))
        .collect()
}

/// H3b：非对象行被跳过，`inserted` 仍虚报原始行数 3（实际落 2）。
#[test]
fn h3b_columnar_inserted_count_inflated() {
    let db = PksDbBuilder::memory().build().expect("memory db");
    columnar_create(
        &db,
        json!([
            {"name": "id", "type": "i64"},
            {"name": "name", "type": "string"},
        ]),
    );

    // 修复后语义：非对象行不再被静默跳过（原行为跳过但 inserted 虚报原始
    // 行数 3），改为整批拒绝（与类型不匹配的原子性语义一致，🟠-18.9）。
    let resp = columnar_insert(
        &db,
        json!([
            {"id": 1, "name": "a"},
            {"id": 2, "name": "b"},
            "not-an-object"
        ]),
    );
    assert!(
        resp.error.is_some(),
        "H3b：非对象行应整批拒绝而非静默跳过+虚报 inserted（实际 success）"
    );
    // 原子性：任一行失败则 0 行落盘
    assert_eq!(columnar_scan(&db, "id").len(), 0, "整批拒绝后不应有行落盘");

    // 合法批：inserted 与实际落库一致。
    let resp = columnar_insert(
        &db,
        json!([
            {"id": 1, "name": "a"},
            {"id": 2, "name": "b"},
        ]),
    );
    assert!(resp.error.is_none(), "合法批不应报错: {:?}", resp.error);
    let reported = resp.data[0]["inserted"].as_u64().expect("inserted");
    let actual = columnar_scan(&db, "id").len() as u64;
    assert_eq!(reported, actual, "inserted 应等于实际落库行数");
}

/// H3c：`nullable: false` 列缺失 → 落库为 Null，NOT NULL 声明失效。
#[test]
fn h3c_columnar_not_null_violated_by_missing_column() {
    let db = PksDbBuilder::memory().build().expect("memory db");
    columnar_create(
        &db,
        json!([
            {"name": "id", "type": "i64", "nullable": false},
            {"name": "name", "type": "string", "nullable": false},
        ]),
    );

    let resp = columnar_insert(&db, json!([{"id": 1}]));
    assert!(
        resp.error.is_some(),
        "H3c：NOT NULL 列缺失应报错而非静默写 Null（实际 success）"
    );
}

// ─── H5：显式事务 insert ttl 静默丢（TTL 只在自动提交路径注册）───

#[test]
fn h5_txn_insert_ttl_silently_lost() {
    let db = PksDbBuilder::memory().build().expect("memory db");
    make_cold_table(&db);

    let begin = exec_as_admin(
        &db,
        &DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "t".into(),
            ..Default::default()
        },
    )
    .expect("begin ok");
    let txn_id = begin.data[0]["transaction_id"]
        .as_str()
        .expect("transaction_id")
        .to_string();

    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".into(),
        data: json!({"id": 1, "status": "active"}),
        ttl: Some(1),
        via: HashMap::from([("transaction_id".to_string(), txn_id.clone())]),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &insert).expect("txn insert ok");
    assert!(resp.error.is_none(), "txn insert 报错: {:?}", resp.error);

    let commit = DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "t".into(),
        via: HashMap::from([("transaction_id".to_string(), txn_id.clone())]),
        data: json!({"transaction_id": txn_id.clone()}),
        ..Default::default()
    };
    exec_as_admin(&db, &commit).expect("commit ok");

    // TTL 注册验证（select 不过滤 TTL 过期行——J3 附带发现，行为级断言会被
    // 掩盖；直接验证注册表与 H6 同口径）。
    assert!(
        db.has_ttl("t", 1),
        "H5：显式事务 insert 的 ttl 未随 COMMIT 补注册（行落盘后永不过期）"
    );
}

// ─── H6：DELETE 不反注册 TTL → 前世 TTL 误杀同 key 新行 ───
// 注：execute_select 本身不过滤 TTL 过期行（J3 附带发现：select 全链路零
// is_expired 调用，只有 DELETE/UPDATE 的读侧过滤），行为级验证会被掩盖。
// 改为直接验证 ttl_manager 注册表：DELETE 后残留条目已清，同 key 复用
// 的新行不再带前世 TTL（否则 DELETE/UPDATE 的 TTL 过滤会误判新行过期）。

#[test]
fn h6_delete_leaves_ttl_killing_reused_key() {
    let db = PksDbBuilder::memory().build().expect("memory db");
    make_cold_table(&db);

    // insert id=1 带 ttl=1s。
    let insert = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".into(),
        data: json!({"id": 1, "status": "old"}),
        ttl: Some(1),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &insert).expect("insert ok");
    assert!(resp.error.is_none(), "insert 报错: {:?}", resp.error);
    assert!(db.has_ttl("t", 1), "前置：insert 带 ttl 应已注册 TTL");

    // 删掉（TTL 还远未到期）→ "t:1" 条目应被反注册。
    let delete = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "t".into(),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    };
    let resp = exec_as_admin(&db, &delete).expect("delete ok");
    assert!(resp.error.is_none(), "delete 报错: {:?}", resp.error);

    assert!(
        !db.has_ttl("t", 1),
        "H6：DELETE 未反注册 TTL，注册表残留 't:1'（同 key 复用的新行会被前世过期时间误杀）"
    );
}
