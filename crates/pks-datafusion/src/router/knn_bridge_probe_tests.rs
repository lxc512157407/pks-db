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

/// 探针③：带 WHERE 的 SQL KNN 现状实证（2026-10-22）。
///
/// 背景：`route_knn_stmt` 因「SQL 行元数据只有 `$vector_meta`/owner，
/// `WHERE cat=1` 转 filters 恒不匹配 → 静默 0 行」而显式拒 WHERE，
/// 交 DataFusion 精确扫。本探针实测该回落路径：**能否跑通 + 结果是否语义正确**。
///
/// 数据：v_i = normalize([1, i*0.01, 0…0])，查询 q=[1,0,…]。i 越大余弦距离越大，
/// 故全表近邻序 = 0<1<…<9（严格可辨，非等距退化）。cat = i%2。
/// 断言带 WHERE cat=1 时真近邻序 = 1<3<5<7<9。
#[tokio::test]
async fn probe_knn_with_where_current_state() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    let r = exec(
        &router,
        "CREATE TABLE t_knnw (id INT PRIMARY KEY, cat INT, embedding VECTOR(10))",
    )
    .await;
    assert!(r.is_ok(), "CREATE TABLE 失败: {r:?}");

    // v_i = [1, i*0.01, 0…0]（未归一也可：余弦只看夹角）
    for i in 0..10i64 {
        let bleed = (i as f64 * 0.01).to_string();
        let mut v: Vec<String> = vec!["0".to_string(); 10];
        v[0] = "1".to_string();
        v[1] = bleed;
        exec(
            &router,
            &format!(
                "INSERT INTO t_knnw (id, cat, embedding) VALUES ({i}, {}, '[{}]')",
                i % 2,
                v.join(", ")
            ),
        )
        .await
        .expect("insert");
    }

    // A. 无 WHERE（已知桥接可用）— 建立基线
    let base = principal_context::scope_with_auth(
        Some(Principal::super_admin("knn-probe")),
        None,
        router.execute_rows("SELECT id FROM t_knnw ORDER BY embedding <=> '[1,0,0,0,0,0,0,0,0,0]' LIMIT 3"),
    )
    .await;
    let base_ids: Vec<i64> = match &base {
        Ok(rows) => rows.iter().map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1)).collect(),
        Err(e) => { eprintln!("PROBE-KNN-WHERE baseline ERROR: {e:?}"); vec![] }
    };
    eprintln!("PROBE-KNN-WHERE baseline(no WHERE) top3 = {base_ids:?}");

    // B. 带 WHERE cat=1：期望真近邻 1,3,5
    let out = principal_context::scope_with_auth(
        Some(Principal::super_admin("knn-probe")),
        None,
        router.execute_rows("SELECT id FROM t_knnw WHERE cat = 1 ORDER BY embedding <=> '[1,0,0,0,0,0,0,0,0,0]' LIMIT 3"),
    )
    .await;
    match &out {
        Ok(rows) => {
            let ids: Vec<i64> = rows
                .iter()
                .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
                .collect();
            eprintln!("PROBE-KNN-WHERE with WHERE rows={} ids={ids:?}", rows.len());
        }
        Err(e) => eprintln!("PROBE-KNN-WHERE with WHERE ERROR: {e:?}"),
    }

    // ==== 实证断言（2026-10-22 实锚，锁定现状语义，防后续改动静默退化）====
    // 基线：无 WHERE 命中 plan66 S5 桥接，走 DSQP ANN，真近邻序严格递增。
    assert_eq!(
        base_ids,
        vec![0, 1, 2],
        "无 WHERE 的 SQL KNN 必须走 DSQP ANN 桥接并返回严格近邻序；\
         退化 = 桥接断（落入精确扫或度量错）：{base_ids:?}"
    );
    // 带 WHERE：`route_knn_stmt` 显式拒 WHERE → 交 DataFusion 精确扫。
    // **功能跑通且语义精确**（历史 plan64 4A 把它转 metadata filters 会静默 0 行）。
    // cat=1 的真近邻序 = 1<3<5（i 越大 v_i 偏离查询越大）。
    let ids: Vec<i64> = out
        .as_ref()
        .expect("带 WHERE 的 SQL KNN 必须可执行（DF 精确扫兜底），报错 = 通路断")
        .iter()
        .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
        .collect();
    assert_eq!(
        ids,
        vec![1, 3, 5],
        "带 WHERE 的 SQL KNN 必须过滤正确且保持距离升序；\
         退化 = 过滤被误转成 vector metadata filters（静默 0 行/错误集）：{ids:?}"
    );
}

/// post-filter 专项（2026-10-22）：300 行（> 候选底数 200），强制走
/// 「ANN 过采样 + 候选集内精确复算」而非退回全表精确扫。
///
/// 数据集故意 > MIN_CANDIDATES(200)：行数小于候选池时 `knn_postfilter` 判定
/// `ann_k >= n`（覆盖全表却还得多付一次 ANN + IN 列表）而主动放弃——那走的仍是
/// 全表精确扫（由 `probe_knn_with_where_current_state` 覆盖）。本例才会真正命中新路径。
#[tokio::test]
async fn probe_knn_with_where_postfilter() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        "CREATE TABLE t_pf (id INT PRIMARY KEY, cat INT, embedding VECTOR(10))",
    )
    .await
    .expect("create");
    // v_i = [1, i*0.001, 0…0]：查询 q=e0，i 越大偏离越大 → 距离严格递增
    for i in 0..300i64 {
        let bleed = (i as f64 * 0.001).to_string();
        let mut v: Vec<String> = vec!["0".to_string(); 10];
        v[0] = "1".to_string();
        v[1] = bleed;
        exec(
            &router,
            &format!(
                "INSERT INTO t_pf (id, cat, embedding) VALUES ({i}, {}, '[{}]')",
                i % 2,
                v.join(", ")
            ),
        )
        .await
        .expect("insert");
    }
    let out = principal_context::scope_with_auth(
        Some(Principal::super_admin("knn-probe")),
        None,
        router.execute_rows(
            "SELECT id FROM t_pf WHERE cat = 1 ORDER BY embedding <=> '[1,0,0,0,0,0,0,0,0,0]' LIMIT 5",
        ),
    )
    .await;
    let ids: Vec<i64> = out
        .as_ref()
        .expect("post-filter 路径必须可执行，报错 = 两阶段接线断")
        .iter()
        .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
        .collect();
    eprintln!(
        "PROBE-KNN-POSTFILTER n=300 rows={} ids={ids:?}",
        out.as_ref().map(|r| r.len()).unwrap_or(0)
    );
    // cat=1 的真近邻 = 奇数 i 中最小的 5 个（距离严格递增）
    assert_eq!(
        ids,
        vec![1, 3, 5, 7, 9],
        "post-filter 必须返回候选集内的**精确**真近邻且保持距离升序；\
         退化 = 过滤误转 vector metadata filters（静默 0 行）或近似序未重算：{ids:?}"
    );
}

/// post-filter 收益基准（2026-10-22，`#[ignore]` 手动跑）。
///
/// 对比同一条「带 WHERE 的 KNN」在两种策略下的延迟：
/// - `post-filter ON`（默认）：ANN 过采样取候选 → 候选内精确复算
/// - `post-filter OFF`（`PKS_SQL_KNN_POSTFILTER=0`）：DataFusion 全表精确扫
///
/// 数据集用 **DSQP 批量 Insert** 建（比逐条 SQL INSERT 快一个量级），
/// 行数须 > 200（候选底数）才真正命中 post-filter 路径。
#[tokio::test]
#[ignore]
async fn bench_knn_postfilter_gain() {
    const N: usize = 20_000;
    const DIM: usize = 64;
    const NQ: usize = 300;

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        &format!("CREATE TABLE t_bench (id INT PRIMARY KEY, cat INT, embedding VECTOR({DIM}))"),
    )
    .await
    .expect("create");

    // 稳定 LCG（不依赖 rand，保证可复现）
    let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut rows: Vec<std::collections::HashMap<String, serde_json::Value>> = Vec::with_capacity(N);
    for i in 0..N {
        let v: Vec<f64> = (0..DIM)
            .map(|_| (next() % 1000) as f64 / 1000.0 - 0.5)
            .collect();
        let mut row = std::collections::HashMap::new();
        row.insert("id".into(), serde_json::json!(i as i64));
        row.insert("cat".into(), serde_json::json!((i % 10) as i64));
        row.insert("embedding".into(), serde_json::json!(v));
        rows.push(row);
    }
    // 分批插入，避免单批过大
    for chunk in rows.chunks(2000) {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t_bench".into(),
            data: serde_json::json!(chunk),
            ..Default::default()
        };
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-bench")),
            None,
            db.execute_async(req),
        )
        .await
        .expect("bulk insert");
    }
    let n = db.executor.vector_store_len("t_bench", "embedding");
    assert!(n > 200, "候选池须 > 200 才命中 post-filter，实际 store 行数={n}");

    let q: Vec<f64> = (0..DIM)
        .map(|_| (next() % 1000) as f64 / 1000.0 - 0.5)
        .collect();
    let q_lit = format!("'[{}]'", q.iter().map(|x| format!("{x:.4}")).collect::<Vec<_>>().join(", "));

    async fn timed(router: &PksSqlRouter, sql: &str) -> (u128, usize) {
        let t = std::time::Instant::now();
        let out = principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-bench")),
            None,
            router.execute_rows(sql),
        )
        .await
        .expect("query");
        (t.elapsed().as_micros(), out.len())
    }

    let sel = format!("SELECT id FROM t_bench WHERE cat = 3 ORDER BY embedding <=> {q_lit} LIMIT 10");
    let plain = format!("SELECT id FROM t_bench ORDER BY embedding <=> {q_lit} LIMIT 10");

    // 预热
    let _ = timed(&router, &sel).await;
    let _ = timed(&router, &plain).await;

    let mut pf: Vec<u128> = Vec::new();
    for _ in 0..NQ {
        pf.push(timed(&router, &sel).await.0);
    }
    // 关闭开关 → 全表精确扫
    unsafe { std::env::set_var("PKS_SQL_KNN_POSTFILTER", "0") };
    let _ = timed(&router, &sel).await;
    let mut off: Vec<u128> = Vec::new();
    for _ in 0..NQ {
        off.push(timed(&router, &sel).await.0);
    }
    let mut ann: Vec<u128> = Vec::new();
    for _ in 0..NQ {
        ann.push(timed(&router, &plain).await.0);
    }
    unsafe { std::env::remove_var("PKS_SQL_KNN_POSTFILTER") };

    let stat = |v: &mut Vec<u128>, tag: &str| {
        v.sort_unstable();
        let avg = v.iter().sum::<u128>() as f64 / v.len() as f64;
        eprintln!(
            "[BENCH-KNN] {tag:22} avg={:>9.1}µs p50={:>9}µs p95={:>9}µs n={}",
            avg,
            v[v.len() / 2],
            v[v.len() * 95 / 100],
            v.len()
        );
    };
    eprintln!("[BENCH-KNN] N={N} DIM={DIM} store_rows={n} queries={NQ}");
    stat(&mut ann, "A 纯ANN(无WHERE)");
    stat(&mut off, "B WHERE+postfilter OFF");
    stat(&mut pf, "B' WHERE+postfilter ON");
}
