//! plan64 切片4 探针：SQL 门 KNN 现状实证。
//! 问题链：① SQL INSERT 的具名 VECTOR 列会不会进 vector store（索引）？
//! ② 不索引时 DSQP VectorSearch 直查具名列返回什么？
//! ③ SQL 门 ORDER BY 距离 LIMIT k 当前落 DF 暴力扫（df_vectorop 已有语义）。

#![cfg(test)]

use crate::engine::PksDb;
use crate::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use crate::router::{PksSqlRouter, RouteResult, RouterError};
use std::sync::Arc;

use pks_auth::principal_context;
use pks_auth::Principal;

async fn exec(router: &PksSqlRouter, sql: &str) -> Result<RouteResult, RouterError> {
    principal_context::scope_with_auth(
        Some(Principal::super_admin("knn-probe")),
        None,
        router.execute(sql),
    )
    .await
}

async fn dsqp_vector_search(
    db: &Arc<PksDb>,
    table: &str,
    field: &str,
    q: Vec<f32>,
    k: usize,
) -> DsqpResponse {
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: table.into(),
        vector: Some(q),
        vector_field: Some(field.into()),
        top_k: Some(k),
        ..Default::default()
    };
    principal_context::scope_with_auth(
        Some(Principal::super_admin("knn-probe")),
        None,
        db.execute_async(req),
    )
    .await
    .expect("vector search")
}

/// 探针①②：SQL INSERT 具名 VECTOR 列 → DSQP VectorSearch（vector_field=具名列）。
/// 数据用正交基向量（one-hot）+ 干扰项——余弦度量下共线数据（如 [i,i,i]）
/// 距离全 0 无区分度，验证不出近邻正确性。
#[tokio::test]
async fn probe_named_vector_column_indexed() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE t_vec (id INT PRIMARY KEY, embedding VECTOR(10))")
        .await
        .expect("create");
    // id=i 的向量 = one-hot(i)（10 维正交基）；查询 one-hot(9) 的真近邻序 =
    // 9（dist 0）> 8/0（0.333…，cos((e9·e8))=0 → dist 1.0；one-hot 间两两 cos=0）
    for i in 0..10 {
        let mut v = vec!["0"; 10];
        v[i] = "1";
        exec(
            &router,
            &format!(
                "INSERT INTO t_vec (id, embedding) VALUES ({i}, '[{}]')",
                v.join(", ")
            ),
        )
        .await
        .expect("insert");
    }
    let query = {
        let mut q = vec![0.0f32; 10];
        q[9] = 1.0;
        q
    };
    let resp = dsqp_vector_search(&db, "t_vec", "embedding", query, 1).await;
    eprintln!(
        "PROBE-KNN named-column search: status={} rows={} top1={:?}",
        resp.status,
        resp.data.len(),
        resp.data.first()
    );
    assert_eq!(resp.status, "success");
    assert_eq!(
        resp.data.len(),
        1,
        "具名 VECTOR 列必须被 SQL INSERT 自动索引（rows=0 = 接线断）"
    );
    let top1 = resp.data[0].get("_id").and_then(|v| v.as_i64());
    assert_eq!(top1, Some(9), "one-hot(9) 的唯一真近邻是 id=9（dist=0），其余全正交 dist=1");
}

/// plan64 切片4A 端到端：SQL KNN 语句（ORDER BY <=> LIMIT）经 router 转译
/// VectorSearch（索引路径），对照同数据 DF 暴力扫（原路）结果一致。
#[tokio::test]
async fn s4_sql_knn_order_by_routes_to_vector_search() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE t_knn (id INT PRIMARY KEY, embedding VECTOR(10))")
        .await
        .expect("create");
    for i in 0..10 {
        let mut v = vec!["0"; 10];
        v[i] = "1";
        exec(
            &router,
            &format!(
                "INSERT INTO t_knn (id, embedding) VALUES ({i}, '[{}]')",
                v.join(", ")
            ),
        )
        .await
        .expect("insert");
    }
    // SQL KNN 形态：ORDER BY 距离 + LIMIT（<=> 由 df_vectorop 改写为
    // cosine_distance 后进 route_knn_stmt 识别）
    let out = principal_context::scope_with_auth(
        Some(Principal::super_admin("knn-probe")),
        None,
        router.execute_rows(
            "SELECT id FROM t_knn ORDER BY embedding <=> '[0,0,0,0,0,0,0,0,0,1]' LIMIT 1",
        ),
    )
    .await
    .expect("knn select");
    eprintln!("PROBE-KNN sql-knn rows: {out:?}");
    assert_eq!(out.len(), 1, "KNN 查询必须返回 1 行: {out:?}");
    let id = out[0].get("id").and_then(|v| v.as_i64());
    assert_eq!(id, Some(9), "SQL KNN 的 top-1 必须命中 one-hot(9)");
}

/// plan64 切片4b：`CREATE INDEX ... USING hnsw/ivfflat` DDL 承接。
#[tokio::test]
async fn s4b_create_index_using_hnsw_accepted() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE t_idx (id INT PRIMARY KEY, embedding VECTOR(10))")
        .await
        .expect("create");
    for i in 0..4 {
        let mut v = vec!["0"; 10];
        v[i] = "1";
        exec(
            &router,
            &format!(
                "INSERT INTO t_idx (id, embedding) VALUES ({i}, '[{}]')",
                v.join(", ")
            ),
        )
        .await
        .expect("insert");
    }
    // 无名 + ops_class + WITH 参数（pgvector 语料主流形态）
    exec(
        &router,
        "CREATE INDEX ON t_idx USING hnsw (embedding vector_cosine_ops) WITH (m = 16, ef_construction = 64)",
    )
    .await
    .expect("create vector index");
    // 自动命名登记 + 元数据可见
    let entity = db.get_entity("t_idx").expect("entity");
    let idx = entity
        .indexes
        .values()
        .find(|i| i.using.as_deref() == Some("hnsw"))
        .expect("hnsw index registered");
    assert_eq!(idx.name, "t_idx_embedding_hnsw_idx", "PG 同款自动命名");
    assert_eq!(
        idx.with_options.get("ops_class").map(String::as_str),
        Some("vector_cosine_ops")
    );
    assert_eq!(idx.with_options.get("m").map(String::as_str), Some("16"));
    // 建索引后 KNN 语义不回归
    let out = principal_context::scope_with_auth(
        Some(Principal::super_admin("knn-probe")),
        None,
        router.execute_rows(
            "SELECT id FROM t_idx ORDER BY embedding <=> '[0,0,0,0,0,0,0,0,0,1]' LIMIT 1",
        ),
    )
    .await
    .expect("knn after index");
    assert_eq!(out.len(), 1);
    // 本表只有 id 0..3 的 one-hot，查询 e9：one-hot 间两两 cos=0 等距，
    // 只断返回行数（上面已断）与 id 落在表内。
    let id = out[0].get("id").and_then(|v| v.as_i64());
    assert!((0..4).contains(&id.unwrap_or(-1)), "id 必在表内: {id:?}");
}

/// 切片4b：非 VECTOR 列 / 未知 ops / 表达式键 → 诚实拒绝。
#[tokio::test]
async fn s4b_vector_index_rejects_misuse() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE t_m (a INT PRIMARY KEY, b TEXT)").await.expect("create");
    // 非 VECTOR 列
    let r = principal_context::scope_with_auth(
        Some(Principal::super_admin("knn-probe")),
        None,
        router.execute("CREATE INDEX ON t_m USING hnsw (b vector_cosine_ops)"),
    )
    .await;
    assert!(r.is_err(), "非 VECTOR 列上的向量索引必须拒绝");
    // 未知 ops class
    let r = principal_context::scope_with_auth(
        Some(Principal::super_admin("knn-probe")),
        None,
        router.execute("CREATE INDEX ON t_m USING hnsw (a bit_hamming_ops)"),
    )
    .await;
    assert!(r.is_err(), "未知 ops class 必须拒绝");
    // 表达式键
    let r = principal_context::scope_with_auth(
        Some(Principal::super_admin("knn-probe")),
        None,
        router.execute("CREATE INDEX ON t_m USING hnsw ((a + 1) vector_l2_ops)"),
    )
    .await;
    assert!(r.is_err(), "表达式向量索引键必须拒绝");
}
