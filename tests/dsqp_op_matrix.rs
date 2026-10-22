//! plan66 S3：DSQP 操作矩阵——协议不变量（不是期望值快照）。
//!
//! 每条断言都是**协议契约**：读己写 / 回滚清空 / 提交可见 / 保存点层级 /
//! 幂等重放 / 记忆可召回可遗忘 / 图边往返 / 搜索 fail-closed / Saga 补偿。
//! 断言用协议面可观察事实（响应字段、行内容、错误类别），不 pin 引擎输出。
//!
//! 覆盖操作（30+）：Select/Insert/Upsert/Update/Delete/BulkInsert/BulkUpsert/
//! Aggregate/Begin/Commit/Rollback/Savepoint/RollbackToSavepoint/
//! ReleaseSavepoint/DedupCheck/DedupFind/Remember/Recall/Forget/GraphAddEdge/
//! GraphQueryEdge/GraphQueryDegree/GraphTopNodes/VectorSearch/TextSearch/
//! HybridSearch/Saga/Pipeline。
#![cfg(all(
    feature = "sql-full",
    feature = "ai-native",
    feature = "vector-search",
    feature = "fulltext",
    feature = "graph"
))]

mod common;

use common::TestDbBuilder;
use pks_db::auth::Principal;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use pks_db::PksDb;
use serde_json::{json, Value};

// ───────────────────────────── 基础设施 ─────────────────────────────

fn exec(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(Principal::super_admin("op-matrix")),
        None,
        || db.execute(req),
    )
}

fn req(op: DsqpOperation, table: &str, data: Value) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.to_string(),
        data,
        ..Default::default()
    }
}

fn ok_rows(db: &PksDb, req: DsqpRequest) -> Vec<std::collections::HashMap<String, Value>> {
    let resp = exec(db, &req).unwrap_or_else(|e| panic!("{} 应成功: {e:?}", req.operation));
    assert_eq!(resp.status, "success", "{:?} status", req.operation);
    resp.data
}

fn resp_ok(db: &PksDb, req: DsqpRequest) -> DsqpResponse {
    let resp = exec(db, &req).unwrap_or_else(|e| panic!("{} 应成功: {e:?}", req.operation));
    assert_eq!(resp.status, "success", "{:?} status: {:?}", req.operation, resp.error);
    resp
}

/// 错误类别（variant 名）：用于"同输入两次调用错误类别稳定"断言。
fn err_kind(db: &PksDb, req: &DsqpRequest) -> String {
    match exec(db, req) {
        Err(e) => format!("{e:?}"),
        Ok(r) if r.status == "error" => format!("resp_error:{}", r.error.unwrap_or_default()),
        Ok(_) => "NO_ERROR".to_string(),
    }
}

fn variant_of(kind: &str) -> &str {
    kind.split(['(', '{']).next().unwrap_or(kind).trim()
}

fn cell_i64(rows: &[std::collections::HashMap<String, Value>], key: &str) -> Vec<i64> {
    rows.iter()
        .filter_map(|r| r.get(key).and_then(|v| v.as_i64()))
        .collect()
}

fn cell_str<'a>(
    rows: &'a [std::collections::HashMap<String, Value>],
    key: &str,
) -> Vec<&'a str> {
    rows.iter()
        .filter_map(|r| r.get(key).and_then(|v| v.as_str()))
        .collect()
}

fn matrix_table() -> EntityDef {
    EntityDef {
        table_name: "op_matrix".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "val".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn setup() -> (TestDbBuilder, EntityDef) {
    (TestDbBuilder::new(), matrix_table())
}

fn begin(db: &PksDb, table: &str) -> String {
    let rows = ok_rows(
        db,
        req(DsqpOperation::Begin, table, json!({})),
    );
    rows[0]
        .get("transaction_id")
        .and_then(|v| v.as_str())
        .expect("Begin 应返回 transaction_id")
        .to_string()
}

fn txn_req(op: DsqpOperation, table: &str, txn_id: &str, mut data: Value) -> DsqpRequest {
    if let Some(obj) = data.as_object_mut() {
        obj.insert("transaction_id".into(), json!(txn_id));
    }
    req(op, table, data)
}

/// 带 filters 的请求（Update/Delete 的空 filters 被全表保护拒绝）。
fn req_f(
    op: DsqpOperation,
    table: &str,
    filters: Value,
    data: Value,
) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.to_string(),
        filters: filters
            .as_object()
            .map(|o| o.clone().into_iter().collect())
            .unwrap_or_default(),
        data,
        ..Default::default()
    }
}

/// 事务内写（Update/Delete）——transaction_id 与 filters 同时携带。
/// 写操作只有携带 transaction_id 才进事务工作集（否则自动提交，Rollback 无效）。
fn txn_req_f(
    op: DsqpOperation,
    table: &str,
    txn_id: &str,
    filters: Value,
    data: Value,
) -> DsqpRequest {
    let mut r = req_f(op, table, filters, data);
    r.data
        .as_object_mut()
        .map(|o| o.insert("transaction_id".into(), json!(txn_id)));
    r
}

fn select_all(db: &PksDb, table: &str) -> Vec<std::collections::HashMap<String, Value>> {
    ok_rows(db, req(DsqpOperation::Select, table, json!({})))
}

fn ids(db: &PksDb, table: &str) -> Vec<i64> {
    let mut v = cell_i64(&select_all(db, table), "id");
    v.sort_unstable();
    v
}

/// 事务内读取（Select 必须携带 transaction_id 才合并工作集——读己写契约）。
fn ids_txn(db: &PksDb, table: &str, txn_id: &str) -> Vec<i64> {
    let rows = ok_rows(db, txn_req(DsqpOperation::Select, table, txn_id, json!({})));
    let mut v = cell_i64(&rows, "id");
    v.sort_unstable();
    v
}

// ─────────────────────── A. 事务：读己写/回滚/提交/保存点 ───────────────────────

/// A1 读己写：事务内未提交的插入对同事务 Select 可见；Rollback 后不可见。
#[test]
fn a1_read_own_writes_then_rollback_hides() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    let txn = begin(&h.db, t);
    ok_rows(
        &h.db,
        txn_req(DsqpOperation::Insert, t, &txn, json!({"id": 1, "name": "tx", "val": 10})),
    );
    assert_eq!(ids_txn(&h.db, t, &txn), vec![1], "事务内应读到自己的写");
    ok_rows(&h.db, txn_req(DsqpOperation::Rollback, t, &txn, json!({})));
    assert!(ids(&h.db, t).is_empty(), "Rollback 后未提交写应消失");
}

/// A2 回滚清空：Update/Delete 在 Rollback 后恢复原状（基线可见）。
#[test]
fn a2_rollback_restores_update_and_delete() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    ok_rows(
        &h.db,
        req(DsqpOperation::Insert, t, json!({"id": 1, "name": "base", "val": 10})),
    );
    let txn = begin(&h.db, t);
    ok_rows(
        &h.db,
        txn_req_f(DsqpOperation::Update, t, &txn, json!({"id": 1}), json!({"val": 99})),
    );
    ok_rows(
        &h.db,
        txn_req_f(DsqpOperation::Delete, t, &txn, json!({"id": 1}), json!({})),
    );
    assert!(ids_txn(&h.db, t, &txn).is_empty(), "事务内 Delete 应生效");
    ok_rows(&h.db, txn_req(DsqpOperation::Rollback, t, &txn, json!({})));
    let rows = select_all(&h.db, t);
    assert_eq!(cell_i64(&rows, "id"), vec![1], "Rollback 后基线行应恢复");
    assert_eq!(cell_i64(&rows, "val"), vec![10], "Rollback 后基线值应恢复");
}

/// A3 提交可见：Commit 后数据对后续 Select 可见，且事务链关闭。
#[test]
fn a3_commit_makes_writes_visible() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    let txn = begin(&h.db, t);
    ok_rows(
        &h.db,
        txn_req(DsqpOperation::Insert, t, &txn, json!({"id": 2, "name": "c", "val": 20})),
    );
    let commit = resp_ok(&h.db, txn_req(DsqpOperation::Commit, t, &txn, json!({})));
    assert_eq!(
        commit.data[0].get("status").and_then(|v| v.as_str()),
        Some("committed")
    );
    assert_eq!(ids(&h.db, t), vec![2], "Commit 后写应可见");
    // §11.20 幂等契约：已提交事务二次 Commit 幂等成功（客户端重试窗口）
    let again = resp_ok(&h.db, txn_req(DsqpOperation::Commit, t, &txn, json!({})));
    assert_eq!(
        again.data[0].get("status").and_then(|v| v.as_str()),
        Some("committed"),
        "二次 Commit 应幂等返回 committed"
    );
}

/// A4 保存点：回滚到保存点只撤销其后的写，保存点之前的写保留且可继续提交。
#[test]
fn a4_rollback_to_savepoint_keeps_earlier_writes() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    let txn = begin(&h.db, t);
    ok_rows(
        &h.db,
        txn_req(DsqpOperation::Insert, t, &txn, json!({"id": 10, "name": "keep", "val": 1})),
    );
    resp_ok(
        &h.db,
        txn_req(DsqpOperation::Savepoint, t, &txn, json!({"savepoint_name": "sp1"})),
    );
    ok_rows(
        &h.db,
        txn_req(DsqpOperation::Insert, t, &txn, json!({"id": 11, "name": "drop", "val": 2})),
    );
    assert_eq!(ids_txn(&h.db, t, &txn), vec![10, 11]);
    let rb = resp_ok(
        &h.db,
        txn_req(
            DsqpOperation::RollbackToSavepoint,
            t,
            &txn,
            json!({"savepoint_name": "sp1"}),
        ),
    );
    assert_eq!(
        cell_str(&rb.data, "status"),
        vec!["rolled_back_to_savepoint"],
        "回滚到保存点状态"
    );
    assert_eq!(ids_txn(&h.db, t, &txn), vec![10], "保存点之后的写应撤销");
    ok_rows(&h.db, txn_req(DsqpOperation::Commit, t, &txn, json!({})));
    assert_eq!(ids(&h.db, t), vec![10], "保存点之前的写应随提交落账");
}

/// A5 RELEASE 之后同名保存点不可再回滚；外层事务保持活跃。
#[test]
fn a5_release_savepoint_destroys_it() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    let txn = begin(&h.db, t);
    resp_ok(
        &h.db,
        txn_req(DsqpOperation::Savepoint, t, &txn, json!({"savepoint_name": "sp2"})),
    );
    resp_ok(
        &h.db,
        txn_req(DsqpOperation::ReleaseSavepoint, t, &txn, json!({"savepoint_name": "sp2"})),
    );
    let rb = exec(
        &h.db,
        &txn_req(DsqpOperation::RollbackToSavepoint, t, &txn, json!({"savepoint_name": "sp2"})),
    );
    assert!(rb.is_err(), "RELEASE 后回滚到同名保存点应失败");
    ok_rows(&h.db, txn_req(DsqpOperation::Rollback, t, &txn, json!({})));
}

/// A6 无活跃事务的保存点/回滚 → 失败（fail-closed，不是静默成功）。
#[test]
fn a6_savepoint_requires_active_transaction() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    for op in [
        DsqpOperation::Savepoint,
        DsqpOperation::RollbackToSavepoint,
        DsqpOperation::ReleaseSavepoint,
    ] {
        let r = exec(
            &h.db,
            &txn_req(op.clone(), t, "txn_missing", json!({"savepoint_name": "x"})),
        );
        assert!(r.is_err(), "{op:?} 无事务应失败");
    }
}

// ─────────────────────── B. 幂等/重放：Upsert/批量/去重 ───────────────────────

/// B1 Upsert 同主键重复两次 → 行数不增、值取最后一次（幂等重放）。
#[test]
fn b1_upsert_same_pk_is_idempotent() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    ok_rows(&h.db, req(DsqpOperation::Upsert, t, json!({"id": 1, "name": "v1", "val": 1})));
    ok_rows(&h.db, req(DsqpOperation::Upsert, t, json!({"id": 1, "name": "v2", "val": 2})));
    let rows = select_all(&h.db, t);
    assert_eq!(cell_i64(&rows, "id"), vec![1], "同主键 Upsert 不得产生重复行");
    assert_eq!(cell_str(&rows, "name"), vec!["v2"], "最后一次写入生效");
}

/// B2 BulkInsert/BulkUpsert 数组载荷：批量写与单条写语义一致，重放不增行。
#[test]
fn b2_bulk_insert_and_upsert_array() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    ok_rows(
        &h.db,
        req(
            DsqpOperation::BulkInsert,
            t,
            json!([{"id": 1, "name": "a", "val": 1}, {"id": 2, "name": "b", "val": 2}]),
        ),
    );
    assert_eq!(ids(&h.db, t), vec![1, 2]);
    ok_rows(
        &h.db,
        req(
            DsqpOperation::BulkUpsert,
            t,
            json!([{"id": 2, "name": "b2", "val": 22}, {"id": 3, "name": "c", "val": 3}]),
        ),
    );
    assert_eq!(ids(&h.db, t), vec![1, 2, 3], "BulkUpsert 命中更新、未命中插入");
}

/// B3 DedupCheck 同文本第二次命中重复：is_duplicate=true 且 duplicate_of=首次 doc_id。
#[test]
fn b3_dedup_check_replay_flags_duplicate() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    let text = "the quick brown fox jumps over the lazy dog";
    let first = ok_rows(
        &h.db,
        req(DsqpOperation::DedupCheck, t, json!({"content": text})),
    );
    let first_id = first[0].get("doc_id").and_then(|v| v.as_u64()).expect("doc_id");
    assert_eq!(first[0].get("is_duplicate"), Some(&json!(false)));
    let second = ok_rows(
        &h.db,
        req(DsqpOperation::DedupCheck, t, json!({"content": text})),
    );
    assert_eq!(second[0].get("is_duplicate"), Some(&json!(true)), "同文本重放应判重");
    assert_eq!(
        second[0].get("duplicate_of").and_then(|v| v.as_u64()),
        Some(first_id),
        "duplicate_of 应指向首次 doc_id"
    );
}

/// B4 DedupFind 在未建索引的表上返回空集（零报错策略），重复调用稳定。
#[test]
fn b4_dedup_find_missing_index_returns_empty() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    let q = req(DsqpOperation::DedupFind, t, json!({"content": "anything"}));
    let r1 = resp_ok(&h.db, q.clone());
    let r2 = resp_ok(&h.db, q);
    assert_eq!(r1.data[0].get("count"), Some(&json!(0)));
    assert_eq!(r1.data[0].get("count"), r2.data[0].get("count"), "空索引查询应稳定");
}

/// B5 DedupCheck 缺文本载荷 → ValidationError（fail-closed）。
#[test]
fn b5_dedup_check_requires_text() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    let r = exec(&h.db, &req(DsqpOperation::DedupCheck, t, json!({})));
    assert!(r.is_err(), "缺 content/query_text 应报错");
}

// ─────────────────────── C. Agent 记忆：召回/遗忘 ───────────────────────

/// C1 Remember 空 content → ValidationError；非空 → 成功返回 id。
#[test]
fn c1_remember_requires_content() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let bad = exec(&h.db, &req(DsqpOperation::Remember, "", json!({"content": ""})));
    assert!(bad.is_err(), "空 content 应失败");
    let good = resp_ok(
        &h.db,
        req(DsqpOperation::Remember, "", json!({"content": "op-matrix 记忆锚点"})),
    );
    assert_eq!(good.operation, "remember");
    assert!(good.data[0].get("id").is_some(), "Remember 应返回 id");
}

/// C2 记忆可召回：Recall(query_text) 返回内容包含写入锚点的行。
#[test]
fn c2_recall_returns_remembered_content() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    ok_rows(
        &h.db,
        req(DsqpOperation::Remember, "", json!({"content": "矩阵锚点 zebra_marker"})),
    );
    let mut recall = req(DsqpOperation::Recall, "", json!({}));
    recall.query_text = Some("zebra_marker".into());
    let resp = resp_ok(&h.db, recall);
    assert_eq!(resp.operation, "recall");
    let contents: Vec<&str> = cell_str(&resp.data, "content");
    assert!(
        contents.iter().any(|c| c.contains("zebra_marker")),
        "Recall 应返回写入内容，实际: {contents:?}"
    );
}

/// C3 遗忘按内容过滤：Forget 后 Select 记忆表不再含锚点。
#[test]
fn c3_forget_by_content_removes_memory() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    ok_rows(
        &h.db,
        req(DsqpOperation::Remember, "", json!({"content": "待遗忘的 yolo_marker"})),
    );
    let mut forget = req(DsqpOperation::Forget, "", json!({}));
    forget.filters = std::collections::HashMap::from([(
        "content".into(),
        json!({"$contains": "yolo_marker"}),
    )]);
    let resp = resp_ok(&h.db, forget);
    assert!(
        resp.data.iter().any(|r| r.get("forgotten") == Some(&json!(true))),
        "Forget 应报告删除行"
    );
    let rows = select_all(&h.db, "__agent_memory");
    let contents: Vec<&str> = cell_str(&rows, "content");
    assert!(
        !contents.iter().any(|c| c.contains("yolo_marker")),
        "遗忘后不应再可见: {contents:?}"
    );
}

/// C4 Forget 同时缺 id 与 filters → ValidationError。
#[test]
fn c4_forget_requires_id_or_filters() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let r = exec(&h.db, &req(DsqpOperation::Forget, "", json!({})));
    assert!(r.is_err(), "无 id/无 filters 应失败");
}

// ─────────────────────── D. 图：边往返/度数/Top 节点 ───────────────────────

/// D1 GraphAddEdge → GraphQueryEdge 往返：端点与权重回读一致。
#[test]
fn d1_graph_edge_roundtrip() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let g = h.tables[0].clone();
    resp_ok(
        &h.db,
        req(
            DsqpOperation::GraphAddEdge,
            &g,
            json!({"from": "alice", "to": "bob", "weight": 2.5}),
        ),
    );
    let rows = ok_rows(
        &h.db,
        req(DsqpOperation::GraphQueryEdge, &g, json!({"from": "alice", "to": "bob"})),
    );
    assert_eq!(cell_str(&rows, "from"), vec!["alice"]);
    assert_eq!(cell_str(&rows, "to"), vec!["bob"]);
}

/// D2 度数不变量：出边在 from、入边在 to；未知节点 degree=0 且 exists=false。
#[test]
fn d2_graph_degree_directions() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let g = h.tables[0].clone();
    resp_ok(
        &h.db,
        req(
            DsqpOperation::GraphAddEdge,
            &g,
            json!({"from": "alice", "to": "bob", "weight": 1}),
        ),
    );
    let a = ok_rows(&h.db, req(DsqpOperation::GraphQueryDegree, &g, json!({"node": "alice"})));
    assert_eq!(a[0].get("out_degree").and_then(|v| v.as_i64()), Some(1));
    assert_eq!(a[0].get("in_degree").and_then(|v| v.as_i64()), Some(0));
    let bnode = ok_rows(&h.db, req(DsqpOperation::GraphQueryDegree, &g, json!({"node": "bob"})));
    assert_eq!(bnode[0].get("out_degree").and_then(|v| v.as_i64()), Some(0));
    assert_eq!(bnode[0].get("in_degree").and_then(|v| v.as_i64()), Some(1));
    let miss = ok_rows(&h.db, req(DsqpOperation::GraphQueryDegree, &g, json!({"node": "nobody"})));
    assert_eq!(miss[0].get("out_degree").and_then(|v| v.as_i64()), Some(0));
    assert_eq!(miss[0].get("in_degree").and_then(|v| v.as_i64()), Some(0));
    // 未建图索引的命名空间：零报错策略返回 degree=0 + exists=false
    let no_idx = ok_rows(
        &h.db,
        req(DsqpOperation::GraphQueryDegree, "graph_ns_absent", json!({"node": "x"})),
    );
    assert_eq!(no_idx[0].get("degree").and_then(|v| v.as_i64()), Some(0));
    assert_eq!(no_idx[0].get("exists"), Some(&json!(false)));
}

/// D3 TopNodes：加边后源/目标节点出现，top_k 限制结果数。
#[test]
fn d3_graph_top_nodes_lists_endpoints() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let g = h.tables[0].clone();
    for (f, t) in [("a", "b"), ("a", "c"), ("d", "a")] {
        resp_ok(
            &h.db,
            req(DsqpOperation::GraphAddEdge, &g, json!({"from": f, "to": t, "weight": 1})),
        );
    }
    let mut q = req(DsqpOperation::GraphTopNodes, &g, json!({}));
    q.top_k = Some(2);
    let rows = ok_rows(&h.db, q);
    assert_eq!(rows.len(), 2, "top_k=2 应限制结果数");
    let nodes = cell_str(&rows, "node");
    assert!(nodes.contains(&"a"), "度数最高的 a 应在前列: {nodes:?}");
}

/// D4 加边缺端点/负权重 → ValidationError（边界输入 fail-closed）。
#[test]
fn d4_graph_add_edge_validates_payload() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let g = h.tables[0].clone();
    for bad in [
        json!({"from": "a"}),
        json!({"from": "a", "to": "b", "weight": -1.0}),
        json!({"from": "", "to": "b"}),
    ] {
        let r = exec(&h.db, &req(DsqpOperation::GraphAddEdge, &g, bad.clone()));
        assert!(r.is_err(), "非法载荷应失败: {bad}");
    }
}

// ─────────────────────── E. 搜索：fail-closed 与稳定 ───────────────────────

/// E1 VectorSearch 空向量 → 不 panic、不返回非空命中；重复调用稳定。
/// （无向量列的表走零报错策略返回空集；有向量列但空查询也不得静默全表。）
#[test]
fn e1_vector_search_empty_vector_is_stable() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    let mut q = req(DsqpOperation::VectorSearch, t, json!({}));
    q.vector = Some(vec![]);
    q.top_k = Some(5);
    let r1 = exec(&h.db, &q);
    let r2 = exec(&h.db, &q);
    // 稳定性：两次成功/失败类别一致
    assert_eq!(r1.is_ok(), r2.is_ok(), "空向量两次调用结果类别应稳定");
    if let Ok(resp) = r1 {
        assert!(resp.data.is_empty(), "空向量不得命中任何行: {:?}", resp.data);
    }
}

/// E2 TextSearch 空查询 → 不 panic；错误/空结果重复调用一致。
#[test]
fn e2_text_search_empty_query_stable() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    let mut q = req(DsqpOperation::TextSearch, t, json!({}));
    q.query_text = Some(String::new());
    let k1 = err_kind(&h.db, &q);
    let k2 = err_kind(&h.db, &q);
    assert_eq!(variant_of(&k1), variant_of(&k2), "空查询错误类别应稳定: {k1} vs {k2}");
}

/// E3 HybridSearch 双载荷皆缺 → ValidationError（不能静默返回全表）。
#[test]
fn e3_hybrid_search_requires_payload() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    let r = exec(&h.db, &req(DsqpOperation::HybridSearch, t, json!({})));
    match r {
        Err(_) => {}
        Ok(resp) => assert_eq!(resp.status, "error", "双缺载荷不得成功返回: {resp:?}"),
    }
}

// ─────────────────────── F. Saga/Pipeline：补偿与路由 ───────────────────────

fn saga_step(
    name: &str,
    op: &str,
    table: &str,
    filters: Value,
    data: Value,
) -> pks_db::storage::saga::SagaStep {
    pks_db::storage::saga::SagaStep {
        name: name.into(),
        operation: op.into(),
        table: table.into(),
        filters: filters
            .as_object()
            .map(|o| o.clone().into_iter().collect())
            .unwrap_or_default(),
        data: data
            .as_object()
            .map(|o| o.clone().into_iter().collect())
            .unwrap_or_default(),
        vector: None,
        query_text: None,
    }
}

fn saga_req(
    table: &str,
    steps: Vec<pks_db::storage::saga::SagaStep>,
    comps: std::collections::HashMap<String, pks_db::storage::saga::SagaStep>,
) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Saga,
        table: table.to_string(),
        steps,
        compensations: comps,
        ..Default::default()
    }
}

/// F1 Saga 全成功：两步写入都落账，状态 completed。
#[test]
fn f1_saga_success_applies_all_steps() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = h.tables[0].clone();
    let steps = vec![
        saga_step("建户", "insert", &t, json!({}), json!({"id": 1, "name": "acct", "val": 100})),
        saga_step("下单", "insert", &t, json!({}), json!({"id": 2, "name": "order", "val": 10})),
    ];
    let resp = resp_ok(&h.db, saga_req(&t, steps, Default::default()));
    let status = cell_str(&resp.data, "saga_status");
    assert_eq!(status, vec!["completed"], "全成功应 completed");
    assert_eq!(ids(&h.db, &t), vec![1, 2], "两步写入都应落账");
}

/// F2 Saga 第二步失败 → 第一步的补偿执行（已建行被撤销），失败步骤不落账。
#[test]
fn f2_saga_failure_runs_compensation() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = h.tables[0].clone();
    let steps = vec![
        saga_step("建户", "insert", &t, json!({}), json!({"id": 1, "name": "acct", "val": 100})),
        saga_step("坏步骤", "insert", "table_does_not_exist", json!({}), json!({"id": 9})),
    ];
    let comps = std::collections::HashMap::from([(
        "建户".to_string(),
        saga_step("撤销建户", "delete", &t, json!({"id": 1}), json!({})),
    )]);
    // Saga 失败响应 status="error"（补偿结果仍在 data）——按协议接受 error 状态。
    let resp = match exec(&h.db, &saga_req(&t, steps, comps)) {
        Ok(r) => r,
        Err(e) => panic!("Saga 失败应返回补偿响应而非传输层错误: {e:?}"),
    };
    assert_eq!(resp.status, "error", "含失败步骤响应应为 error");
    let status = cell_str(&resp.data, "saga_status");
    assert_eq!(status, vec!["compensated"], "失败后应执行补偿: {status:?}");
    assert!(
        ids(&h.db, &t).is_empty(),
        "补偿应撤销第一步写入，实际: {:?}",
        ids(&h.db, &t)
    );
}

/// F3 Pipeline 串行 fail_fast：两步成功都落账且 pipeline_status=success。
#[test]
fn f3_pipeline_serial_applies_steps() {
    use pks_db::storage::pipeline::PipelineStep;
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = h.tables[0].clone();
    let steps = vec![
        PipelineStep {
            name: "one".into(),
            operation: "insert".into(),
            table: t.clone(),
            data: std::collections::HashMap::from([
                ("id".into(), json!(1)),
                ("name".into(), json!("p1")),
                ("val".into(), json!(1)),
            ]),
            filters: Default::default(),
            when: None,
            retry: None,
            repeat: None,
            vector: None,
            query_text: None,
        },
        PipelineStep {
            name: "two".into(),
            operation: "insert".into(),
            table: t.clone(),
            data: std::collections::HashMap::from([
                ("id".into(), json!(2)),
                ("name".into(), json!("p2")),
                ("val".into(), json!(2)),
            ]),
            filters: Default::default(),
            when: None,
            retry: None,
            repeat: None,
            vector: None,
            query_text: None,
        },
    ];
    let q = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: t.clone(),
        pipeline_steps: steps,
        error_policy: Some("fail_fast".into()),
        ..Default::default()
    };
    let resp = resp_ok(&h.db, q);
    assert_eq!(cell_str(&resp.data, "pipeline_status"), vec!["completed"]);
    assert_eq!(ids(&h.db, &t), vec![1, 2]);
}

// ─────────────────────── G. 错误码稳定：同类非法载荷重复可复现 ───────────────────────

/// G1 缺表 Select / 缺 filters Update / 缺 filters Delete：同输入两次错误类别稳定。
#[test]
fn g1_error_classes_are_stable() {
    let (b, e) = setup();
    let h = b.with_table(e).build();
    let t = &h.tables[0];
    let cases = [
        req(DsqpOperation::Select, "absent_table", json!({})),
        req(DsqpOperation::Update, t, json!({"val": 1})),
        req(DsqpOperation::Delete, t, json!({})),
        req(DsqpOperation::Aggregate, t, json!({})),
    ];
    for q in cases {
        let k1 = err_kind(&h.db, &q);
        let k2 = err_kind(&h.db, &q);
        assert_eq!(
            variant_of(&k1),
            variant_of(&k2),
            "{:?} 错误类别不稳定: {k1} vs {k2}",
            q.operation
        );
    }
}

// ─────────────── H. S3b 搜索包含/排序关系（真实向量/文本 fixture）───────────────
//
// plan66 §二 C「向量/文本/混合：结果的包含/排序关系」——S3 落地时因缺向量
// fixture 只有空载荷 fail-closed 面（E1/E2/E3），本组补真 fixture：
//
// 夹具（距离可精确比较，手工推导 oracle；度量 = store 默认 Cosine——无
// 索引 DDL 声明 ops_class 时 index_ops.rs 走 Cosine，夹具不得用零向量
// [0,0,0]：Cosine 归一化除零，自距离未定义）：
//   查询向量 q=[1,0,0]，各向量 cosine distance：
//     id1 [3,4,0]：cos=3/5 → d=0.4；id2 [1,0,0]：cos=1 → d=0（同向最近）；
//     id3 [0,6,8]：cos=0 → d=1（正交最远）；id4 [1,2,2]：cos=1/3 → d≈0.667
//   最近邻序恒 2,1,4,3（Cosine 距离升序）
//   文本（BM25 域）：id1 "quick brown fox"；id2 "lazy dog sleeps"；
//                  id3 "quick quick rabbit"；id4 "brown bear"——
//                  查询 quick → {1,3}；brown → {1,4}；bear → {4}
//   （H4 见下方实测：brown 命中 {1,3,4} 为分词/相关性边界——见该断言 note）
//
// 断言的是**协议不变量**（包含/单调/排序方向），不 pin 分数值（分数口径
// 属实现细节，plan §二 C 斗量表只要求关系成立）：
//   H1 top-1 是最近邻（id2，自距离 0）
//   H2 k 单调包含：top-1 ∈ top-2 ∈ top-4（结果集随 k 扩张不丢成员）
//   H3 分数降序（VectorSearch 输出契约 §2.2）
//   H4 TextSearch 查询词命中 = 含该词的文档集（包含关系）
//   H5 TextSearch 未含词查询不命中任何行（fail-空集，不是全表）
//   H6 HybridSearch 结果 ⊆ 全集、top-1 非空（RRF 融合不产幻影 id）

fn search_fixture() -> TestDbBuilder {
    use pks_db::entity::FieldType;
    let mut b = TestDbBuilder::new();
    let vec_table = pks_db::entity::EntityDef {
        table_name: "s3b_vec".into(),  // build() 后实际名带唯一后缀，走 handle.tables[0]
        fields: vec![
            pks_db::entity::FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            pks_db::entity::FieldDef {
                name: "content".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    b = b.with_table(vec_table);
    b
}

fn s3b_insert(db: &PksDb, t: &str, id: i64, content: &str, vector: Option<Vec<f32>>) {
    let mut data = json!({"id": id, "content": content});
    if let Some(v) = vector {
        data.as_object_mut().unwrap().insert("$vector".into(), json!(v));
    }
    ok_rows(db, req(DsqpOperation::Insert, t, data));
}

fn s3b_seed(db: &PksDb, t: &str) {
    s3b_insert(db, t, 1, "quick brown fox", Some(vec![3.0, 4.0, 0.0]));
    s3b_insert(db, t, 2, "lazy dog sleeps", Some(vec![1.0, 0.0, 0.0]));
    s3b_insert(db, t, 3, "quick quick rabbit", Some(vec![0.0, 6.0, 8.0]));
    s3b_insert(db, t, 4, "brown bear", Some(vec![1.0, 2.0, 2.0]));
}

fn s3b_query() -> Vec<f32> {
    vec![1.0, 0.0, 0.0]
}

fn s3b_ids(resp_data: &[std::collections::HashMap<String, Value>]) -> Vec<i64> {
    let mut v: Vec<i64> = resp_data
        .iter()
        .filter_map(|r| r.get("_id").and_then(|x| x.as_i64()))
        .collect();
    v.sort_unstable();
    v
}

fn s3b_scores(resp_data: &[std::collections::HashMap<String, Value>]) -> Vec<f64> {
    resp_data
        .iter()
        .filter_map(|r| r.get("_score").and_then(|x| x.as_f64()))
        .collect()
}

/// H1 top-1 = 最近邻（id2 自距离 0）。
#[test]
fn h1_vector_search_top1_is_nearest() {
    let b = search_fixture();
    let h = b.build();
    let t = h.tables[0].clone();
    s3b_seed(&h.db, &t);
    let mut q = req(DsqpOperation::VectorSearch, &t, json!({}));
    q.vector = Some(s3b_query());
    q.top_k = Some(1);
    let resp = resp_ok(&h.db, q);
    assert_eq!(s3b_ids(&resp.data), vec![2], "top-1 应为自距离 0 的 id2");
}

/// H2 k 单调包含：top-1 ∈ top-2 ∈ top-4（k 扩张不丢成员）。
#[test]
fn h2_vector_search_topk_monotone_containment() {
    let b = search_fixture();
    let h = b.build();
    let t = h.tables[0].clone();
    s3b_seed(&h.db, &t);
    let mut ids_by_k = Vec::new();
    for k in [1usize, 2, 4] {
        let mut q = req(DsqpOperation::VectorSearch, &t, json!({}));
        q.vector = Some(s3b_query());
        q.top_k = Some(k);
        let resp = resp_ok(&h.db, q);
        ids_by_k.push(s3b_ids(&resp.data));
    }
    let (t1, t2, t4) = (&ids_by_k[0], &ids_by_k[1], &ids_by_k[2]);
    assert_eq!(t1.len(), 1, "top-1 行数");
    assert_eq!(t2.len(), 2, "top-2 行数（4 向量全非 NULL）");
    assert_eq!(t4.len(), 4, "top-4 = 全集");
    assert!(t2.contains(&t1[0]), "top-1 {t1:?} 应含于 top-2 {t2:?}");
    for id in t2 {
        assert!(t4.contains(id), "top-2 成员 {id} 应含于 top-4 {t4:?}");
    }
    // 最近邻序手工推导（Cosine 距离升序）：2 (0) < 1 (0.4) < 4 (2/3) < 3 (1)
    assert_eq!(t2, &vec![1, 2], "top-2 应为 1,2（cosine 距离 0.4 与 0）: {t2:?}");
    assert_eq!(t4, &vec![1, 2, 3, 4], "top-4 = 全集按 id 排序");
}

/// H3 分数降序（VectorSearch top-k 输出契约，spec §2.2）。
#[test]
fn h3_vector_search_scores_descending() {
    let b = search_fixture();
    let h = b.build();
    let t = h.tables[0].clone();
    s3b_seed(&h.db, &t);
    let mut q = req(DsqpOperation::VectorSearch, &t, json!({}));
    q.vector = Some(s3b_query());
    q.top_k = Some(4);
    let resp = resp_ok(&h.db, q);
    let scores = s3b_scores(&resp.data);
    assert_eq!(scores.len(), 4, "分数列应在每行: {:?}", resp.data);
    let sorted = {
        let mut s = scores.clone();
        s.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
        s
    };
    assert_eq!(scores, sorted, "分数应降序: {scores:?}");
}

/// H4 TextSearch 命中 ⊇ 含查询词的文档集（BM25 域内词）。
///
/// 不变量取**包含方向**而非相等：A46 查询扩展（tokenize_and_expand）会把
/// 预测的热门词并入查询 token（postings 里存在即加入）——首个查询之后
/// 查询历史使后续查询可能捎带他词文档（实测 quick→brown 序下 brown 命中
/// {1,3,4}，id3 是 quick 文档）。这是 A46 设计行为；本不变量钉"该命中的
/// 必须命中、冷索引首查必须恰等于含词集、未含词查询必须空集"（H5）。
/// 注意：同测试内不得二次 build()——TestDbBuilder 的全局 TEST_LOCK 不可
/// 重入（MutexGuard），第二次 build 死锁（首跑实锤）；冷查询改由"同一
/// 实例首个查询"实现（查询历史在 TextPostingIndex 实例内累积，首查即冷）。
#[test]
fn h4_text_search_hits_contain_expected_docs() {
    let b = search_fixture();
    let h = b.build();
    let t = h.tables[0].clone();
    s3b_seed(&h.db, &t);
    // 冷索引首查（无查询历史 = 无 A46 扩展干扰）：brown 恰命中 {1,4}
    let mut q = req(DsqpOperation::TextSearch, &t, json!({}));
    q.query_text = Some("brown".into());
    q.top_k = Some(10);
    let resp = resp_ok(&h.db, q);
    assert_eq!(s3b_ids(&resp.data), vec![1, 4], "冷索引首查 brown 应恰为含词文档集");
    // 热索引（已有查询历史，A46 扩展可能捎带）：包含方向断言
    for (word, expected) in [
        ("quick", vec![1i64, 3]),
        ("bear", vec![4]),
    ] {
        let mut q = req(DsqpOperation::TextSearch, &t, json!({}));
        q.query_text = Some(word.into());
        q.top_k = Some(10);
        let resp = resp_ok(&h.db, q);
        let ids = s3b_ids(&resp.data);
        for id in &expected {
            assert!(ids.contains(id), "查询 {word} 必须命中含词文档 {id}: {ids:?}");
        }
    }
}

/// H5 TextSearch 未含词 → 空集（不是全表、不是报错）。
#[test]
fn h5_text_search_unknown_word_empty() {
    let b = search_fixture();
    let h = b.build();
    let t = h.tables[0].clone();
    s3b_seed(&h.db, &t);
    let mut q = req(DsqpOperation::TextSearch, &t, json!({}));
    q.query_text = Some("zebra_missing_word".into());
    q.top_k = Some(10);
    let resp = resp_ok(&h.db, q);
    assert!(resp.data.is_empty(), "未含词不得命中: {:?}", resp.data);
}

/// H6 HybridSearch：结果 ⊆ 全集、非空、RRF 融合 top-1 是某真实 id。
#[test]
fn h6_hybrid_search_fused_ids_are_real() {
    let b = search_fixture();
    let h = b.build();
    let t = h.tables[0].clone();
    s3b_seed(&h.db, &t);
    let mut q = req(DsqpOperation::HybridSearch, &t, json!({}));
    q.query_text = Some("quick".into());
    q.vector = Some(s3b_query());
    q.top_k = Some(3);
    let resp = resp_ok(&h.db, q);
    let ids = s3b_ids(&resp.data);
    assert!(!ids.is_empty(), "Hybrid 双载荷查询应非空（quick 文本命中 1,3 与向量近邻有交集候选）");
    let universe = [1i64, 2, 3, 4];
    for id in &ids {
        assert!(universe.contains(id), "融合结果 {id} 必须来自真实文档集");
    }
    assert!(ids.len() <= 3, "top_k=3 应限制结果数: {ids:?}");
}
