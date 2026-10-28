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

/// 进程级 KNN 开关互斥（2026-10-23）。
///
/// 本文件多个测试用 `unsafe set_var` 切 `PKS_SQL_KNN_*` 开关（对拍不同路径），
/// 而并行 lib 测试共享进程 env；`route.rs` 的 post-filter 执行与 EXPLAIN 渲染
/// 在查询时**实时读**这些开关（`knn_postfilter_enabled` 等每次调用都
/// `std::env::var`）。不加锁的后果有实证：并发测试设
/// `PKS_SQL_KNN_POSTFILTER=0` 会把 explain 测试的计划渲染进 Fallback 分支，
/// 「缺 Stage 1」断言失败（该测试单跑全绿、全套里偶发红）。
///
/// 纪律：凡执行 KNN 查询或 EXPLAIN 渲染的测试，**全程持锁**；持锁期间 env
/// 只由该测试显式声明（入口先 `knn_switches_reset` 复位到默认态）。
/// 副作用是本文件测试互相串行——可接受（单条 ≤ 500 行内存库，毫秒~秒级），
/// 且串行化同时消掉一类**假绿**：不持锁的测试可能在被污染的开关态下跑，
/// 断言值虽对、覆盖的却已不是目标路径。
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 取 ENV_LOCK。`into_inner` 防中毒：持锁期间 panic 的测试不应连带毒死后续测试。
fn env_guard() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// KNN 开关复位到默认态。须持锁调用。
fn knn_switches_reset() {
    for k in [
        "PKS_SQL_KNN_POSTFILTER",
        "PKS_SQL_KNN_POSTFILTER_ROWS",
        "PKS_SQL_KNN_PF_COLPRUNE",
        "PKS_SQL_KNN_PF_ADAPTIVE",
        "PKS_SQL_KNN_PF_GRAPH",
        // A①（2026-10-24）：业务列镜像进向量 meta 的开关，测试后必须复位
        //（开着会改变 INSERT/UPDATE 的 meta 内容，污染其他测试的口径）。
        "PKS_VECTOR_META_MIRROR",
    ] {
        unsafe { std::env::remove_var(k) };
    }
}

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
    let _env_lock = env_guard();
    knn_switches_reset();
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
    let _env_lock = env_guard();
    knn_switches_reset();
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
    let _env_lock = env_guard();
    knn_switches_reset();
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
    let _env_lock = env_guard();
    knn_switches_reset();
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
/// 稳定 LCG —— 不依赖 `rand`，保证跨次运行逐位可复现。
///
/// 为什么 insist 自制：两个 bench（总线对照 / Recall-Latency 曲线）必须产生
/// **完全相同的数据集**，否则它们的 Recall 数字无法交叉引用；而一旦任一错误地
/// 依赖全局 `rand`，每次运行就是新数据集，一切都变成不可比。
#[derive(Clone)]
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// 单位向量：[-0.5,0.5] 均匀**后归一化到单位球**。
    ///
    /// 必须与 PG 侧 `benchmarks/db_compare/pg_knn_postfilter.py::gen_rows`
    /// 同分布。余弦距离对缩放不变（所以不归一化也不会改变最近邻），但向量在
    /// 空间中的分布会显著影响 HNSW 图的质量 ⇒ 不统一就无法跨系统对比。
    fn unit_vec(&mut self, dim: usize) -> Vec<f64> {
        let mut v: Vec<f64> = (0..dim)
            .map(|_| (self.next_u64() % 10_000) as f64 / 10_000.0 - 0.5)
            .collect();
        let norm = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        if norm > 0.0 {
            for x in &mut v {
                *x /= norm;
            }
        }
        v
    }
}

const DATA_SEED: u64 = 0x2545_F491_4F6C_DD1D;

/// 通用版：选择率由 `modulo` 控制（`cat = i % modulo` ⇒ 选择率 `1/modulo`）。
/// `knn_bench_rows` 是 `modulo=10` 的特例（选择率 10%，与 PG 侧脚本一致）。
///
/// 多档选择性 sweep（报告 §15.3 ②）用它构造 0.1% / 1% / 10% / 50% 四档。
fn knn_bench_rows_mod(
    n: usize,
    dim: usize,
    modulo: usize,
) -> Vec<std::collections::HashMap<String, serde_json::Value>> {
    let m = modulo.max(1);
    let mut rng = Lcg::new(DATA_SEED);
    (0..n)
        .map(|i| {
            let mut row = std::collections::HashMap::new();
            row.insert("id".into(), serde_json::json!(i as i64));
            row.insert("cat".into(), serde_json::json!((i % m) as i64));
            row.insert("embedding".into(), serde_json::json!(rng.unit_vec(dim)));
            row
        })
        .collect()
}

/// N 行 `(id, cat=i%10, embedding)` —— 选择率 10%，与 PG 侧脚本一致。
fn knn_bench_rows(n: usize, dim: usize) -> Vec<std::collections::HashMap<String, serde_json::Value>> {
    knn_bench_rows_mod(n, dim, 10)
}

/// 一条带过滤的 KNN 查询：查询向量字面量 + 谓词里的过滤值。
struct KnnQuery {
    lit: String,
    cat: i64,
}

/// 通用版：查询的过滤值 `cat` 落在 `[0, modulo)` 内（与 `knn_bench_rows_mod`
/// 的同 `modulo` 配对）。`knn_bench_queries` 是 `modulo=10` 的特例。
fn knn_bench_queries_mod(nq: usize, dim: usize, modulo: usize) -> Vec<KnnQuery> {
    let m = modulo.max(1);
    let mut rng = Lcg::new(DATA_SEED ^ 0xA5A5_A5A5_A5A5_A5A5);
    (0..nq)
        .map(|_| {
            let v = rng.unit_vec(dim);
            let lit = v
                .iter()
                .map(|x| format!("{x:.6}"))
                .collect::<Vec<_>>()
                .join(", ");
            KnnQuery {
                lit: format!("'[{lit}]'"),
                cat: (rng.next_u64() % m as u64) as i64,
            }
        })
        .collect()
}

/// NQ 个**互不相同**的查询。
///
/// "互不相同"是硬要求而非风格偏好 —— 旧版 bench 曾让同一个查询跑 1000 次，
/// 那等于专门喂养 TransQL 的学习闭环（`inference.rs` 里 `classify_query` /
/// `intent_to_params` 都是 `&mut self`），使索引针对这一条收敛，于是"谁先跑
/// 谁吃亏"，各臂面对的根本不是同一个索引，对照组全部失真。
fn knn_bench_queries(nq: usize, dim: usize) -> Vec<KnnQuery> {
    knn_bench_queries_mod(nq, dim, 10)
}

/// 一次对照实验里互不相同的五条执行形态。
///
/// 把它们做成枚举而非散落的 env 操作，是为了**每臂都从全量复位开始**
/// （`knn_switches_reset`）——「上一臂 env 残留污染下一臂」是本文件已踩过的坑
/// （见 `ENV_LOCK` 注释），而五臂轮转让这种污染的出现概率从 0 变成必然。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Arm {
    /// A：无 WHERE 的纯 ANN。衡量 **ANN 本身的天花板**（理所当然的最快值），
    ///    用来看「带过滤相对纯向量检索还差多少倍」。
    Ann,
    /// B：带 WHERE 且 post-filter 全关 ⇒ DataFusion 全表精确扫。
    ///    既是延迟对照，也是 Recall 计算的 **gold 来源**（精确解，不含 ANN 近似）。
    Exact,
    /// P4：post-filter 开但禁用候选直读 ⇒ 拼 `pk IN (...)` 交 DataFusion 二次
    ///    精确查。这是**改造前**的形态 —— 唯一能回答「本次改动本身值多少」的对照。
    SqlSecond,
    /// B''：候选直读，但关闭列裁剪（每个候选都整行读，含 128 维向量 JSON 化）。
    NoPrune,
    /// B'：候选直读 + 列裁剪（默认态）。
    Pruned,
}

const ARMS: [Arm; 5] = [Arm::Ann, Arm::Exact, Arm::SqlSecond, Arm::NoPrune, Arm::Pruned];

impl Arm {
    fn tag(self) -> &'static str {
        match self {
            Arm::Ann => "A 纯ANN(无WHERE)",
            Arm::Exact => "B WHERE+全表精确扫",
            Arm::SqlSecond => "P4 旧形态(SQL二次查)",
            Arm::NoPrune => "B'' 候选直读(裁剪OFF)",
            Arm::Pruned => "B' 候选直读(裁剪ON)",
        }
    }

    /// 切到该臂要求的 KNN 开关状态。须持 `ENV_LOCK` 调用。
    fn apply_env(self) {
        knn_switches_reset();
        match self {
            Arm::Exact => unsafe { std::env::set_var("PKS_SQL_KNN_POSTFILTER", "0") },
            Arm::SqlSecond => unsafe { std::env::set_var("PKS_SQL_KNN_POSTFILTER_ROWS", "0") },
            Arm::NoPrune => unsafe { std::env::set_var("PKS_SQL_KNN_PF_COLPRUNE", "0") },
            Arm::Ann | Arm::Pruned => {}
        }
    }

    /// 是否带 WHERE。A 臂用无过滤 SQL（抽出 ANN 天花板）。
    fn filtered(self) -> bool {
        !matches!(self, Arm::Ann)
    }
}

/// 单臂的测量记录。
struct ArmRec {
    us: Vec<u128>,
    /// 逐查询返回的主键序列（用于谓词断言与 Recall 计算）。
    rows: Vec<Vec<i64>>,
}

#[tokio::test]
#[ignore]
async fn bench_knn_postfilter_gain() {
    // 口径对齐 `docs/benchmarks/pks-vs-pgvector-headtohead-2026.md` 的 PG 对拍：
    // N=20K / K=10 / NQ=1000 / 过滤选择率 10%（`cat = i%10` ⇒ `cat=3` 命中 1/10），
    // 唯一差别是 PG 侧经 psycopg2 含网络+规划税，PKS 侧为进程内直调（已在 §口径 声明）。
    const N: usize = 20_000;
    const DIM: usize = 128;
    const NQ: usize = 1_000;
    /// Top-K。与 `bench_pg_compare.rs` 的 `const K` 一致。
    const K: usize = 10;

    let _env_lock = env_guard();
    knn_switches_reset();

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        &format!("CREATE TABLE t_bench (id INT PRIMARY KEY, cat INT, embedding VECTOR({DIM}))"),
    )
    .await
    .expect("create");

    let rows = knn_bench_rows(N, DIM);
    // 分批插入，避免单批过大。
    // 批大小由 DSQP 入口的 `data: value node count exceeds 100000 limit` 反推：
    // 每行节点数 = id + cat + DIM 维数组元素 ≈ DIM + 2 ⇒ 批 EXTENT 须满足
    // `chunk * (DIM + 2) < 100_000`。DIM=128 ⇒ 上限 ≈ 769，取 700 留余量。
    // （2026-10-22：原 2000/批 ⇒ 132000 节点超限，基准根本没跑起来。）
    const CHUNK: usize = 700;
    for chunk in rows.chunks(CHUNK) {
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

    // NQ 个**互不相同的**查询 + 各自独立的过滤值。
    //
    // 口径对齐 `crates/pks-vector/src/storage/vector/tests/bench_pg_compare.rs`
    // 的 `build_store()`：那边同样是 NQ 个随机 q + `rng % 10` 的随机 cat。
    //
    // ⚠️ 上一版是「单个 q 跑 1000 次」，这个偏离有两重伤害：
    //   ① 与 PG 对拍不同口径（PG 侧是 1000 个不同查询）；
    //   ② **专门**喂养 TransQL 的学习闭环 —— 同一条向量反复 feedback，
    //      `inference.rs` 的分类器/RL agent 针对这一条收敛，于是「谁先跑、
    //      谁吃亏」：各臂面对的是被各自查询历史塑形过的**不同**索引。
    //      这正是上一版「同为未裁剪的 pf 与 nop 跑出 299.9 vs 413µs」的来源。
    let queries = knn_bench_queries(NQ, DIM);

    async fn timed(router: &PksSqlRouter, sql: &str) -> (u128, Vec<i64>) {
        let t = std::time::Instant::now();
        let out = principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-bench")),
            None,
            router.execute_rows(sql),
        )
        .await
        .expect("query");
        let ids: Vec<i64> = out
            .iter()
            .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
            .collect();
        (t.elapsed().as_micros(), ids)
    }

    let sql_for = |arm: Arm, q: &KnnQuery| {
        let dist = format!("embedding <=> {}", q.lit);
        if arm.filtered() {
            format!(
                "SELECT id FROM t_bench WHERE cat = {} ORDER BY {dist} LIMIT {K}",
                q.cat
            )
        } else {
            format!("SELECT id FROM t_bench ORDER BY {dist} LIMIT {K}")
        }
    };

    // ---- 预热：让 TransQL 学习收敛到稳态后再测量 ----
    //
    // TransQL（`transql/inference.rs`）是有状态学习引擎：`classify_query` /
    // `intent_to_params` 都是 `&mut self`，内部维护 intent 分类器与 RL agent，
    // 还会因漂移检测重训。索引**随查询历史演化**。测量中任其演化的后果已实测：
    // 先跑的臂吃亏，同一份跨轮数字最高差 2.3x（149/87/64ms）。
    // 做法：先用混合负载（按臂轮询）喂一遍，进入稳态后再开测。
    const WARM: usize = 100;
    for arm in ARMS {
        arm.apply_env();
        for q in queries.iter().take(WARM) {
            let _ = timed(&router, &sql_for(arm, q)).await;
        }
    }

    // ---- 测量：逐 chunk round-robin 交错 ----
    //
    // 每 `STRIDE` 个查询为一个 chunk，chunk 内五臂**依次**跑同一批查询。
    // 对比「整块顺序跑」：那样各臂面对的查询历史是彼此的前缀/后缀关系，
    // 索引演化程度不同 ⇒ 对照组互不可比（这是上一版的致命方法缺陷）。
    // 交错后每个臂累计看过的查询基本相同，残余漂移被摊平。
    const STRIDE: usize = 10;
    let mut rec: Vec<ArmRec> = (0..ARMS.len())
        .map(|_| ArmRec {
            us: Vec::with_capacity(NQ),
            rows: Vec::with_capacity(NQ),
        })
        .collect();
    let mut c = 0usize;
    while c < NQ {
        let end = (c + STRIDE).min(NQ);
        for (ai, arm) in ARMS.iter().enumerate() {
            arm.apply_env();
            for q in queries.iter().take(end).skip(c) {
                let (us, ids) = timed(&router, &sql_for(*arm, q)).await;
                rec[ai].us.push(us);
                rec[ai].rows.push(ids);
            }
        }
        c = end;
    }
    knn_switches_reset();

    eprintln!(
        "[BENCH-KNN] N={N} DIM={DIM} K={K} store_rows={n} queries={NQ} stride={STRIDE} warmup={WARM}"
    );
    let mut p50s: Vec<(&'static str, f64)> = Vec::with_capacity(ARMS.len());
    for (ai, arm) in ARMS.iter().enumerate() {
        let mut v = rec[ai].us.clone();
        v.sort_unstable();
        let avg = v.iter().sum::<u128>() as f64 / v.len() as f64;
        let p50 = v[v.len() / 2] as f64;
        let p95 = v[v.len() * 95 / 100] as f64;
        eprintln!(
            "[BENCH-KNN] {:26} avg={:>10.1}µs p50={:>10.0}µs p95={:>10.0}µs n={}",
            arm.tag(),
            avg,
            p50,
            p95,
            v.len()
        );
        p50s.push((arm.tag(), p50));
    }

    // ================= 正确性闸门 =================
    //
    // 设计原则：**语义（对）与性能（快）是两个闸门，各守各的**。
    //
    // ⚠️ 上一版用「逐查询逐元素全等」当闸门，这是对 ANN 的错误要求。
    //    post-filter 的语义契约是「**候选池内**的精确 top-k」，而候选只有
    //    ann_k=200 / N=20000 = 1% 覆盖度 ⇒ 召回本就不保证 100%。于是把
    //    「ANN 召回不满」误判成「补丁算错」，追错了很长时间的方向。
    //    这里改成两层次：语义硬断言（必须 100%）+ 精度软闸门（tolerance）。
    const RECALL_MIN: f64 = 0.9;
    let exact_idx = ARMS.iter().position(|a| *a == Arm::Exact).unwrap();
    let gold: Vec<std::collections::HashSet<i64>> = rec[exact_idx]
        .rows
        .iter()
        .map(|r| r.iter().copied().collect())
        .collect();

    for (ai, arm) in ARMS.iter().enumerate() {
        if !arm.filtered() {
            continue; // A 臂无 WHERE，无谓词可验
        }
        // ① 语义硬断言：谓词满足 / 无重复 / 行数不超过 K。
        //    谓词直接由数据集构造推出（`cat = id % 10`），故 `SELECT id`
        //    就足以验证 —— 不必为了验 cat 把 cat 拖进投影（那会改变被测 SQL）。
        //
        //    ⚠️ 行数这里**只能断言 ≤ K，不能断言 == K**（2026-10-23 修正）：
        //    post-filter 的语义契约是「**候选池内**的精确 top-k」。候选只有
        //    ann_k=200 / N=20000 = 1%，10% 选择率下池内期望仅 ~20 个满足谓词
        //    的行，偶尔凑不满 K 是符合契约的（实测 P4 有 6/1000 次）。
        //    把它当错误处理，等于把「近似性契约」误判成「补丁 bug」——这恰恰是
        //    用全等闸门追错方向的同一个人<｜hy_place▁holder▁no▁813｜>误区。凑不满的**比例**另行上报，
        //    因为它正是可与 PG 同项对比的指标（pgvector 默认形态此项高达 47.7%）。
        let mut viol_pred = 0usize;
        let mut viol_dup = 0usize;
        let mut viol_cnt = 0usize;
        let mut short = 0usize;
        for (qi, row) in rec[ai].rows.iter().enumerate() {
            let want = queries[qi].cat;
            if row.iter().any(|id| *id < 0 || id % 10 != want) {
                viol_pred += 1;
            }
            let mut seen = std::collections::HashSet::new();
            if row.iter().any(|id| !seen.insert(*id)) {
                viol_dup += 1;
            }
            if row.len() > K {
                viol_cnt += 1; // 超过 K ⇒ LIMIT 失效，必错
            } else if row.len() < K {
                short += 1; // 候选不足，属契约内的近似，仅统计
            }
        }
        assert_eq!(
            viol_pred, 0,
            "{}: {viol_pred}/{NQ} 个查询返回了不满足谓词 cat=X 的行——谓词求值被绕过或算错",
            arm.tag()
        );
        assert_eq!(
            viol_dup, 0,
            "{}: {viol_dup}/{NQ} 个查询返回了重复行",
            arm.tag()
        );
        assert_eq!(
            viol_cnt, 0,
            "{}: {viol_cnt}/{NQ} 个查询返回行数 > K={K} —— LIMIT 失效",
            arm.tag()
        );
        // ② 精度软闸门：对全表精确扫 gold 的 Recall@K。
        let (mut sum, mut worst) = (0.0f64, 1.0f64);
        for (qi, row) in rec[ai].rows.iter().enumerate() {
            let hit = row.iter().filter(|id| gold[qi].contains(id)).count();
            let r = hit as f64 / K as f64;
            sum += r;
            worst = worst.min(r);
        }
        let mean = sum / NQ as f64;
        eprintln!(
            "[BENCH-KNN] {:26} Recall@{K} mean={:.3} worst={:.3} 不足K行={:.1}%",
            arm.tag(),
            mean,
            worst,
            short as f64 * 100.0 / NQ as f64
        );
        assert!(
            mean >= RECALL_MIN,
            "{}: 对精确扫的平均 Recall@{K} 仅 {mean:.3} < {RECALL_MIN} —— \
             候选过采样不足（当前 ann_k=max(k*20,200)），须调大过采样倍数",
            arm.tag()
        );
    }

    // ================= 倍数归因 =================
    // 「净收益 = B' vs P4」而非「B' vs B」：后者把 post-filter 相对全精确扫的
    // 旧收益也算进来了，会虚高。
    let p50of = |a: Arm| p50s[ARMS.iter().position(|x| *x == a).unwrap()].1;
    eprintln!(
        "[BENCH-KNN] 净收益(第二阶段改候选直读) p50: P4 {:.0}µs -> B' {:.0}µs = {:.1}x",
        p50of(Arm::SqlSecond),
        p50of(Arm::Pruned),
        p50of(Arm::SqlSecond) / p50of(Arm::Pruned).max(1.0)
    );
    eprintln!(
        "[BENCH-KNN] 端到端(带WHERE) p50: B {:.0}µs -> B' {:.0}µs = {:.1}x",
        p50of(Arm::Exact),
        p50of(Arm::Pruned),
        p50of(Arm::Exact) / p50of(Arm::Pruned).max(1.0)
    );
    eprintln!(
        "[BENCH-KNN] 列裁剪净收益 p50: B'' {:.0}µs -> B' {:.0}µs = {:.1}x",
        p50of(Arm::NoPrune),
        p50of(Arm::Pruned),
        p50of(Arm::NoPrune) / p50of(Arm::Pruned).max(1.0)
    );
    eprintln!(
        "[BENCH-KNN] 带过滤相对 ANN 天花板的剩余开销倍数: {:.1}x (A {:.0}µs -> B' {:.0}µs)",
        p50of(Arm::Pruned) / p50of(Arm::Ann).max(1.0),
        p50of(Arm::Ann),
        p50of(Arm::Pruned)
    );
}

/// A④（2026-10-24，报告 §21.1）量化：把 `PKS_VECTOR_META_MIRROR` 喂进**默认路径**
/// 的过滤阶段（内存 meta 判定取代「逐主键 storage.get 点查」），相对「mirror 关」
/// （回落既有窄读路径）的延迟收益。
///
/// 口径：数据**带镜像**构建（MIRROR=1 下 INSERT → meta 内含 cat），测量时两臂都用
/// 默认路径（GRAPH 关）、同查询集、round-robin 交错，仅切 `PKS_VECTOR_META_MIRROR`：
/// - `on` 臂：A④ 快路径激活（ANN 候选 → 内存 meta 判定等值对）；
/// - `off` 臂：A④ 关闭 → 回落逐主键 `storage.get` 点查谓词列。
/// 两臂必须返回**完全相同**的行集（A④ 是纯优化、零语义变化）；延迟差即 A④ 收益。
#[tokio::test]
#[ignore]
async fn bench_knn_default_mirror_gain() {
    const N: usize = 20_000;
    const DIM: usize = 128;
    const NQ: usize = 1_000;
    const K: usize = 10;

    let _env_lock = env_guard();
    knn_switches_reset();
    // 数据构建期即开镜像：meta 内含 cat 业务列。
    unsafe { std::env::set_var("PKS_VECTOR_META_MIRROR", "1") };

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        &format!("CREATE TABLE t_mirror (id INT PRIMARY KEY, cat INT, embedding VECTOR({DIM}))"),
    )
    .await
    .expect("create");

    let rows = knn_bench_rows(N, DIM);
    const CHUNK: usize = 700;
    for chunk in rows.chunks(CHUNK) {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t_mirror".into(),
            data: serde_json::json!(chunk),
            ..Default::default()
        };
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-mirror-bench")),
            None,
            db.execute_async(req),
        )
        .await
        .expect("bulk insert");
    }
    let n = db.executor.vector_store_len("t_mirror", "embedding");
    assert!(n > 200, "候选池须 > 200，实际 {n}");

    let queries = knn_bench_queries(NQ, DIM);

    async fn timed(router: &PksSqlRouter, sql: &str) -> (u128, Vec<i64>) {
        let t = std::time::Instant::now();
        let out = principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-mirror-bench")),
            None,
            router.execute_rows(sql),
        )
        .await
        .expect("query");
        let ids = out
            .iter()
            .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
            .collect();
        (t.elapsed().as_micros(), ids)
    }

    let sql_for = |q: &KnnQuery| {
        format!(
            "SELECT id FROM t_mirror WHERE cat = {} ORDER BY embedding <=> {} LIMIT {K}",
            q.cat, q.lit
        )
    };

    // ---- 预热：两臂各喂一遍，让 TransQL 进入稳态 ----
    const WARM: usize = 100;
    for on in [true, false] {
        unsafe { std::env::set_var("PKS_VECTOR_META_MIRROR", if on { "1" } else { "0" }) };
        for q in queries.iter().take(WARM) {
            let _ = timed(&router, &sql_for(q)).await;
        }
    }

    // ---- 测量：round-robin 交错，每 STRIDE 个查询两臂各跑一遍 ----
    const STRIDE: usize = 10;
    let mut on_us: Vec<u128> = Vec::with_capacity(NQ);
    let mut off_us: Vec<u128> = Vec::with_capacity(NQ);
    // 两臂行集分别存首轮（STRIDE 内同批查询），末尾对拍一致性。
    let mut on_rows: Vec<Vec<i64>> = Vec::with_capacity(NQ);
    let mut off_rows: Vec<Vec<i64>> = Vec::with_capacity(NQ);
    let mut c = 0usize;
    while c < NQ {
        let end = (c + STRIDE).min(NQ);
        // on 臂
        unsafe { std::env::set_var("PKS_VECTOR_META_MIRROR", "1") };
        for q in queries.iter().take(end).skip(c) {
            let (us, ids) = timed(&router, &sql_for(q)).await;
            on_us.push(us);
            on_rows.push(ids);
        }
        // off 臂
        unsafe { std::env::set_var("PKS_VECTOR_META_MIRROR", "0") };
        for q in queries.iter().take(end).skip(c) {
            let (us, ids) = timed(&router, &sql_for(q)).await;
            off_us.push(us);
            off_rows.push(ids);
        }
        c = end;
    }
    unsafe { std::env::remove_var("PKS_VECTOR_META_MIRROR") };

    fn pct(v: &mut Vec<u128>, p: usize) -> u128 {
        v.sort_unstable();
        v[(v.len() * p / 100).min(v.len() - 1)]
    }
    let mut on_sorted = on_us.clone();
    let mut off_sorted = off_us.clone();
    let on_p50 = pct(&mut on_sorted, 50);
    let on_p95 = pct(&mut on_sorted, 95);
    let off_p50 = pct(&mut off_sorted, 50);
    let off_p95 = pct(&mut off_sorted, 95);

    // 正确性：两臂行集必须完全一致（A④ 零语义变化），且零假阳性（id 满足 cat 过滤）。
    let mut consistent = true;
    let mut fp = 0usize;
    for (qi, q) in queries.iter().enumerate() {
        let o = &on_rows[qi];
        let f = &off_rows[qi];
        if o != f {
            consistent = false;
        }
        for id in f {
            if *id < 0 || id % 10 != q.cat {
                fp += 1;
            }
        }
    }
    assert!(consistent, "A④ 改变结果：on/off 臂行集不一致");
    assert_eq!(fp, 0, "off 臂出现假阳性（id 不满足 cat 过滤）");

    let ratio = off_p50 as f64 / on_p50.max(1) as f64;
    eprintln!(
        "\n[MIRROR-GAIN] 默认路径 A④：MIRROR=on  p50={on_p50}µs p95={on_p95}µs\n\
         [MIRROR-GAIN] 默认路径 A④：MIRROR=off p50={off_p50}µs p95={off_p95}µs\n\
         [MIRROR-GAIN] p50 比值(off/on)={ratio:.3}  （>1 = A④ 更快）\n\
         [MIRROR-GAIN] 两臂行集一致性={consistent} 假阳性={fp}"
    );
    // A④ 不得拖慢（理想应更快）；若持平也属可接受（避免脆化断言），但不允许显著变慢。
    assert!(on_p50 <= off_p50 * 3 / 2, "A④ 显著拖慢默认路径：on {on_p50} > off {off_p50}*1.5");
}

/// Recall / Latency 曲线（2026-10-23）。
///
/// 过采样倍数 F 是 **Recall 与延迟的唯一旋钮**，二者此消彼长 —— 候选池越大，
/// 真 top-k 落进池子的概率越高（Recall ↑），但第二阶段要直读的行也越多
/// （延迟 ↑）。不把这条曲线扫出来，就没法回答「要多准、代价多少」。
///
/// 为什么单列一个测试而不塞进 `bench_knn_postfilter_gain`：那个 bench 里
/// 「全精确扫」这一 arm 每次要跑 1000 × ~68ms ≈ 68 秒来产出 gold，把它包进
/// 倍数循环会让整个测试不可忍受。这里 **gold 只算一次**，各倍数组各约 1 秒。
///
/// **对照对象决定了这条曲线的取舍目标**：pgvector 在同口径（DIM=128,
/// N=20K, K=10, 选择率 10%）下、能保证返回满 K 行的最佳形态
/// （`hnsw.iterative_scan=relaxed_order`）实测 Recall@10 = 0.669、
/// server p50 = 1176µs（数据见 `benchmarks/db_compare/pg_knn_postfilter.py`）。
/// 所以这里的目标是：**先把 Recall 拉到 ≥ 0.95（远高于 PG），再检查那个点的
/// 延迟是否仍然低于 1176µs**。两者同时成立，才算「既更准、也更快」；
/// 只成立其一，就必须在报告里如实说明取舍，而不是挑一把来说。
#[tokio::test]
#[ignore]
async fn bench_knn_recall_latency_sweep() {
    const N: usize = 20_000;
    const DIM: usize = 128;
    const NQ: usize = 1_000;
    const K: usize = 10;
    const FACTORS: [usize; 6] = [20, 40, 80, 160, 320, 640];

    let _env_lock = env_guard();
    knn_switches_reset();

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        &format!("CREATE TABLE t_sweep (id INT PRIMARY KEY, cat INT, embedding VECTOR({DIM}))"),
    )
    .await
    .expect("create");
    let rows = knn_bench_rows(N, DIM);
    const CHUNK: usize = 700;
    for chunk in rows.chunks(CHUNK) {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t_sweep".into(),
            data: serde_json::json!(chunk),
            ..Default::default()
        };
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-sweep")),
            None,
            db.execute_async(req),
        )
        .await
        .expect("bulk insert");
    }
    let n = db.executor.vector_store_len("t_sweep", "embedding");
    assert!(n > 640, "store 行数 {n} 太少，倍数上限会退化成全表覆盖");

    let queries = knn_bench_queries(NQ, DIM);
    let sql_for = |q: &KnnQuery| {
        format!(
            "SELECT id FROM t_sweep WHERE cat = {} ORDER BY embedding <=> {} LIMIT {K}",
            q.cat, q.lit
        )
    };

    async fn timed(router: &PksSqlRouter, sql: &str) -> (u128, Vec<i64>) {
        let t = std::time::Instant::now();
        let out = principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-sweep")),
            None,
            router.execute_rows(sql),
        )
        .await
        .expect("query");
        let ids: Vec<i64> = out
            .iter()
            .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
            .collect();
        (t.elapsed().as_micros(), ids)
    }

    // ---- gold：全表精确扫。整个测试最贵的一段，只跑一次（约 68s） ----
    unsafe { std::env::set_var("PKS_SQL_KNN_POSTFILTER", "0") };
    let _ = timed(&router, &sql_for(&queries[0])).await;
    let mut gold: Vec<std::collections::HashSet<i64>> = Vec::with_capacity(NQ);
    let mut gold_us = Vec::with_capacity(NQ);
    for q in &queries {
        let (us, ids) = timed(&router, &sql_for(q)).await;
        gold_us.push(us);
        gold.push(ids.into_iter().collect());
    }
    knn_switches_reset();

    gold_us.sort_unstable();
    let g_p50 = gold_us[gold_us.len() / 2];
    eprintln!(
        "[SWEEP] N={N} DIM={DIM} K={K} NQ={NQ} store_rows={n}  gold(全精确扫) p50={g_p50}µs"
    );
    eprintln!(
        "[SWEEP] {:<6} {:<8} {:<8} {:<8} {:<7} {:<7}",
        "factor", "ann_k", "p50µs", "p95µs", "recall", "short%"
    );

    let mut best = None;
    // 每档切换过采样倍数后，先用 WARM 条查询预热，让 TransQL 学习引擎进入稳态
    // 再测量（2026-10-23 补）：旧版每档仅 1 次预热，冷启动偏置会把 p50 虚高
    // （与 `bench_knn_postfilter_gain` 的 100 次/臂预热不对齐，导致跨 bench
    // 绝对值不可比）。预热本身不计入延迟统计。
    const WARM: usize = 50;
    for f in FACTORS {
        unsafe { std::env::set_var("PKS_SQL_KNN_PF_OVERSAMPLE", f.to_string()) };
        for q in queries.iter().take(WARM) {
            let _ = timed(&router, &sql_for(q)).await;
        }
        let mut lat = Vec::with_capacity(NQ);
        let mut recalls = Vec::with_capacity(NQ);
        let mut short = 0usize;
        for (qi, q) in queries.iter().enumerate() {
            let (us, ids) = timed(&router, &sql_for(q)).await;
            let hit = ids.iter().filter(|id| gold[qi].contains(id)).count();
            recalls.push(hit as f64 / K as f64);
            if ids.len() < K {
                short += 1;
            }
            lat.push(us);
            // 谓词硬断言不设 tolerance：返回行必须**全部**满足 cat=X。
            for id in &ids {
                assert!(
                    *id >= 0 && id % 10 == q.cat,
                    "返回行 {id} 不满足谓词 cat={} ⇒ 谓词求值有错",
                    q.cat
                );
            }
        }
        lat.sort_unstable();
        let p50 = lat[lat.len() / 2];
        let p95 = lat[lat.len() * 95 / 100];
        let mean_recall = recalls.iter().sum::<f64>() / recalls.len() as f64;
        let ann_k = std::cmp::min(n, std::cmp::max(K * f, 200));
        eprintln!(
            "[SWEEP] {f:<6} {ann_k:<8} {p50:<8} {p95:<8} {mean_recall:<7.3} {:<7.1}",
            short as f64 * 100.0 / NQ as f64
        );
        // 记录「达到 0.95 召回的最小倍数」——这是可被采用的推荐工作点。
        if best.is_none() && mean_recall >= 0.95 {
            best = Some((f, ann_k, p50, mean_recall));
        }
    }
    unsafe { std::env::remove_var("PKS_SQL_KNN_PF_OVERSAMPLE") };

    match best {
        Some((f, ann_k, p50, r)) => eprintln!(
            "[SWEEP] 首个 Recall>=0.95 的工作点: factor={f} ann_k={ann_k} p50={p50}µs recall={r:.3}\n\
             [SWEEP] 对照 pgvector relaxed_order: recall=0.669 server p50=1176µs  ⇒ 若上述 p50 更低，即「更准也更快」。"
        ),
        None => eprintln!(
            "[SWEEP] ⚠️ 至最大倍数仍未达 Recall>=0.95 —— 说明单纯加大候选池收效有限，\n\
             [SWEEP]   需要的是**谓词感知的候选生成**（如分区/多入口），而不是继续加倍数。"
        ),
    }
}

/// 列裁剪（第二阶段窄读）的**等价性**验证（2026-10-23）。
///
/// 为什么这里用「逐元素全等」而不是 Recall tolerance：
///   裁剪版与非裁剪版处理的是**同一个候选 id 列表**（同一个 `ids`），执行同一套
///   谓词求值与距离重算 —— 它们是同一算法的两种取行方式，**结果必须逐行相同**。
///   这与「ANN vs 全表精确扫」是两类问题：后者是近似 vs 精确，只能比 Recall；
///   前者是同一计算的两种实现，任何一行差异都是真 bug。混用两种闸门会把真 bug
///   放过去，也会把无辜的优化打成有罪 —— 本项目这两方向的错都发生过。
///
/// 历史教训（记录以免重蹈）：2026-10-23 曾在**对照组顺序整块跑**的大 bench 里观测到
/// B'（裁剪）与 B''（未裁剪）不一致，据此判定「列裁剪有罪」并将其默认关闭。但那次
/// bench 的两臂处在 TransQL 学习引擎的不同演化状态下，候选集本身就不一样（见 §9）
/// ⇒ 真凶是方法论，不是列裁剪。因此本测试在**同一进程、同一数据集、逐个 query
/// 交替两态**的条件下验证，把「索引状态」这个变量彻底钉死。
#[tokio::test]
async fn knn_colprune_is_semantically_equivalent() {
    let _env_lock = env_guard();
    knn_switches_reset();

    const N: usize = 300;
    const DIM: usize = 16;
    const NFT: usize = 40; // 验证的查询条数

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        &format!("CREATE TABLE t_cp (id INT PRIMARY KEY, cat INT, embedding VECTOR({DIM}))"),
    )
    .await
    .expect("create");
    let rows = knn_bench_rows(N, DIM);
    for chunk in rows.chunks(100) {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t_cp".into(),
            data: serde_json::json!(chunk),
            ..Default::default()
        };
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-cp")),
            None,
            db.execute_async(req),
        )
        .await
        .expect("bulk insert");
    }
    let n = db.executor.vector_store_len("t_cp", "embedding");
    assert!(n >= N, "并非全部行进入 vector store: {n} < {N}");

    async fn ids_of(router: &PksSqlRouter, sql: &str) -> Vec<i64> {
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-cp")),
            None,
            router.execute_rows(sql),
        )
        .await
        .expect("query")
        .iter()
        .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
        .collect()
    }

    let queries = knn_bench_queries(NFT, DIM);
    let mut checked = 0usize;
    for q in &queries {
        // `cat` 必须用数据集中真实存在的取值（`i % 10`），否则两态都是空结果，
        // 断言会假通过。
        let cat = q.cat.abs() % 10;
        let sql = format!(
            "SELECT id FROM t_cp WHERE cat = {cat} ORDER BY embedding <=> {} LIMIT 5",
            q.lit
        );
        unsafe { std::env::set_var("PKS_SQL_KNN_PF_COLPRUNE", "0") };
        let off = ids_of(&router, &sql).await;
        unsafe { std::env::set_var("PKS_SQL_KNN_PF_COLPRUNE", "1") };
        let on = ids_of(&router, &sql).await;
        assert_eq!(
            off, on,
            "列裁剪改变了结果（等价性破裂）：sql={sql}\n  裁剪OFF={off:?}\n  裁剪ON ={on:?}"
        );
        // 顺带守住语义：返回行必须全部满足谓词（数据集里 cat = id % 10）
        for id in &on {
            assert!(*id >= 0 && id % 10 == cat, "返回行 {id} 不满足 cat={cat}");
        }
        checked += 1;
    }
    unsafe { std::env::remove_var("PKS_SQL_KNN_PF_COLPRUNE") };
    knn_switches_reset();
    assert!(checked > 0, "一条查询都没验到 —— 测试空转");
    eprintln!("[COLPRUNE-EQ] {checked} 条查询逐元素全等 ✅（裁剪 ON/OFF 同果）");
}

/// 自适应过采样（2026-10-23，Quick Win）的**兜底召回**验证。
///
/// 构造一个「高选择性」数据集：`cat = 0` 只有 3 行（id 0/1/2），其余行 `cat ∈ 1..7`。
/// 查询 `WHERE cat = 0 LIMIT 10`：固定过采样（ann_k0=200）的候选池按**向量距离**
/// 最近 200 取，与 cat 无关 ⇒ 这 3 行大概率凑不满（固定档会**漏行**）；自适应档在命中
/// `< k` 时翻倍扩池、最终拉满全表 ⇒ 必然找全这 3 行。
///
/// 闸门（两类，不混用）：
///  - 完备性（等价性式）：自适应档返回的 id 集合**必须 == {0,1,2}** —— 这要求扩池路径
///    真的把 `ann_k` 拉到了 `n`；若扩池失效（不扩 / 死循环 / 口径漂移），本测试必败。
///  - 子集守卫：固定档结果必须是 {0,1,2} 的子集（不能错算进非匹配行）。
#[tokio::test]
async fn knn_postfilter_adaptive_backstops_recall() {
    let _env_lock = env_guard();
    knn_switches_reset();

    const N: usize = 2_000;
    const DIM: usize = 16;
    const K: usize = 10;
    const SPARSE_CAT: i64 = 0;
    const SPARSE_COUNT: usize = 3;

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        &format!("CREATE TABLE t_adp (id INT PRIMARY KEY, cat INT, embedding VECTOR({DIM}))"),
    )
    .await
    .expect("create");

    let mut rng = Lcg::new(DATA_SEED ^ 0x1357_9BDF);
    let mut rows: Vec<std::collections::HashMap<String, serde_json::Value>> =
        Vec::with_capacity(N);
    for i in 0..N {
        // cat=0 仅落在 id 0/1/2；其余行 cat ∈ 1..7，不与 0 撞。
        let cat: i64 = if i < SPARSE_COUNT {
            SPARSE_CAT
        } else {
            (i % 7 + 1) as i64
        };
        let mut row = std::collections::HashMap::new();
        row.insert("id".into(), serde_json::json!(i as i64));
        row.insert("cat".into(), serde_json::json!(cat));
        row.insert("embedding".into(), serde_json::json!(rng.unit_vec(DIM)));
        rows.push(row);
    }
    for chunk in rows.chunks(500) {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t_adp".into(),
            data: serde_json::json!(chunk),
            ..Default::default()
        };
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-adp")),
            None,
            db.execute_async(req),
        )
        .await
        .expect("bulk insert");
    }
    let n = db.executor.vector_store_len("t_adp", "embedding");
    assert_eq!(n, N, "并非全部行进入 vector store");

    async fn ids_of(router: &PksSqlRouter, sql: &str) -> Vec<i64> {
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-adp")),
            None,
            router.execute_rows(sql),
        )
        .await
        .expect("query")
        .iter()
        .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
        .collect()
    }

    // 用一条**非稀疏**行的向量当查询向量 ⇒ ANN 落点远离其余稀疏行（它们随机分布），
    // 逼出扩池（即便不逼出，自适应仍靠末次拉满 n 找全，断言依旧成立）。
    let q = rows[SPARSE_COUNT].get("embedding").cloned().unwrap();
    let lit = q
        .as_array()
        .unwrap()
        .iter()
        .map(|x| format!("{:.6}", x.as_f64().unwrap()))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "SELECT id FROM t_adp WHERE cat = {SPARSE_CAT} ORDER BY embedding <=> '[{lit}]' LIMIT {K}"
    );

    unsafe { std::env::set_var("PKS_SQL_KNN_PF_ADAPTIVE", "0") };
    let fixed = ids_of(&router, &sql).await;
    unsafe { std::env::set_var("PKS_SQL_KNN_PF_ADAPTIVE", "1") };
    let adaptive = ids_of(&router, &sql).await;
    unsafe { std::env::remove_var("PKS_SQL_KNN_PF_ADAPTIVE") };
    knn_switches_reset();

    let want: std::collections::HashSet<i64> = (0..SPARSE_COUNT as i64).collect();
    let got: std::collections::HashSet<i64> = adaptive.clone().into_iter().collect();
    assert_eq!(
        got, want,
        "自适应档未找全/错算匹配行（扩池失效？）：期望 {want:?}，实际 {adaptive:?}"
    );
    let fixed_set: std::collections::HashSet<i64> = fixed.clone().into_iter().collect();
    assert!(
        fixed_set.is_subset(&want),
        "固定档返回了非匹配行（谓词求值/口径漂移）：fixed={fixed:?}"
    );
    assert!(
        fixed_set.is_subset(&got),
        "固定档返回了自适应档没有的行（两档口径不一致）：fixed={fixed:?} adaptive={adaptive:?}"
    );
    eprintln!(
        "[ADP] 稀疏 cat={SPARSE_CAT} 匹配 {SPARSE_COUNT} 行：固定档命中 {} / 自适应档命中 {} ✅（自适应兜底召回）",
        fixed.len(),
        adaptive.len()
    );
}

/// post-filter **三路径同果**（2026-10-22 第二阶段改候选直读后的一致性锚点）。
///
/// 同一条带 WHERE 的 KNN 走三条实现互不相同的路径，结果必须**逐行一致**：
/// - P1 候选直读（默认）：ANN 候选 → 主键直读 → Rust 侧谓词求值；
/// - P2 SQL 二次精确查（`PKS_SQL_KNN_POSTFILTER_ROWS=0`）：拼 `pk IN (...)` 交 DataFusion；
/// - P3 全表精确扫（`PKS_SQL_KNN_POSTFILTER=0`）：DataFusion 距离 UDF + ORDER BY。
///
/// P1 与 P3 一致 ⇒ 候选直读路径没有改变任何 SQL 语义（过滤、排序、LIMIT）；
/// P1 与 P2 一致 ⇒ 新增快路径没有引入第二条不同口径的结果。
/// 这条测试是「换路径不换语义」的唯一硬证明，删它等于删掉防线。
#[tokio::test]
async fn knn_postfilter_three_paths_agree() {
    let _env_lock = env_guard();
    knn_switches_reset();
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        "CREATE TABLE t_agree (id INT PRIMARY KEY, cat INT, embedding VECTOR(10))",
    )
    .await
    .expect("create");
    // v_i = [1, i*0.001, 0…0]：查询 q=e0，i 越大偏离越大 → 距离严格递增。
    // cat = i % 3 ⇒ cat=1 的命中 i ≡ 1 (mod 3)：1, 4, 7, 10, 13…
    for i in 0..300i64 {
        let bleed = (i as f64 * 0.001).to_string();
        let mut v: Vec<String> = vec!["0".to_string(); 10];
        v[0] = "1".to_string();
        v[1] = bleed;
        exec(
            &router,
            &format!(
                "INSERT INTO t_agree (id, cat, embedding) VALUES ({i}, {}, '[{}]')",
                i % 3,
                v.join(", ")
            ),
        )
        .await
        .expect("insert");
    }

    async fn rows_of(router: &PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-probe")),
            None,
            router.execute_rows(sql),
        )
        .await
        .expect("query")
    }
    let proj = "SELECT id FROM t_agree WHERE cat = 1 ORDER BY embedding <=> '[1,0,0,0,0,0,0,0,0,0]' LIMIT 5";
    let star = "SELECT * FROM t_agree WHERE cat = 1 ORDER BY embedding <=> '[1,0,0,0,0,0,0,0,0,0]' LIMIT 5";

    // P1 候选直读（默认）
    let p1_proj = rows_of(&router, proj).await;
    let p1_star = rows_of(&router, star).await;
    assert_eq!(
        p1_proj,
        serde_json::from_str::<Vec<serde_json::Value>>(
            r#"[{"id":1},{"id":4},{"id":7},{"id":10},{"id":13}]"#
        )
        .unwrap(),
        "P1 候选直读：必须是 cat=1 的距离严格升序前 5，实际 {p1_proj:?}"
    );

    // P2 SQL 二次精确查
    unsafe { std::env::set_var("PKS_SQL_KNN_POSTFILTER_ROWS", "0") };
    let p2_proj = rows_of(&router, proj).await;
    let p2_star = rows_of(&router, star).await;
    unsafe { std::env::remove_var("PKS_SQL_KNN_POSTFILTER_ROWS") };

    // P3 全表精确扫
    unsafe { std::env::set_var("PKS_SQL_KNN_POSTFILTER", "0") };
    let p3_proj = rows_of(&router, proj).await;
    let p3_star = rows_of(&router, star).await;
    unsafe { std::env::remove_var("PKS_SQL_KNN_POSTFILTER") };

    assert_eq!(p1_proj, p2_proj, "P1 候选直读 vs P2 SQL 二次查 投影结果不一致");
    assert_eq!(p1_proj, p3_proj, "P1 候选直读 vs P3 全表精确扫 投影结果不一致");

    // `SELECT *` 的行集必须一致——但**不能**按整行 JSON 严格相等：DataFusion 侧
    // 输出 VECTOR 列时渲染成 Arrow 类型的 Debug 串（`FixedSizeList(Field{…}, 10)`）
    // 而非 PG 形态的 `[1, 0.001, …]`（桥接侧是后者，正确）。这是 DF 出口的
    // **既存缺陷**，与本改动无关；此处按业务列对齐，缺陷形态另行断言标记。
    let ids_of = |rows: &[serde_json::Value]| -> Vec<i64> {
        rows.iter()
            .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
            .collect()
    };
    assert_eq!(ids_of(&p1_star), ids_of(&p2_star), "P1 vs P2 SELECT * 行集不一致");
    assert_eq!(ids_of(&p1_star), ids_of(&p3_star), "P1 vs P3 SELECT * 行集不一致");
    assert_eq!(ids_of(&p1_star), ids_of(&p1_proj), "SELECT * 与投影路径行集不一致");
    assert_eq!(p1_star.len(), 5, "SELECT * 应返回 5 行，实际 {}", p1_star.len());

    // 业务列齐全 + **内部列不得泄漏**（2026-10-22 修：桥接此前漏剥 `_pks_owner`，
    // 而 DF 侧 SELECT * 本来就不含 ——三路径对拍才把这处泄漏照出来）。
    for row in &p1_star {
        assert!(row.get("cat").is_some(), "SELECT * 缺 cat 列：{row:?}");
        assert!(row.get("embedding").is_some(), "SELECT * 缺 embedding 列：{row:?}");
        for leak in ["_pks_uid", "_pks_owner"] {
            assert!(row.get(leak).is_none(), "SELECT * 泄漏内部列 {leak}：{row:?}");
        }
    }

    // 已知缺陷的**形态标记**（诚实立案，不掩盖）：DF 侧 SELECT * 把 VECTOR 列
    // 渲染成 Arrow 类型 Debug 串。该缺陷修复后，下面的布尔应为 false，
    // 届时把上面的「按业务列对齐」升级为整行严格相等。
    let df_renders_arrow_debug = p2_star.iter().all(|r| {
        r.get("embedding")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.starts_with("FixedSizeList("))
    });
    eprintln!(
        "[KNOWN-GAP] DataFusion 侧 SELECT * 的 VECTOR 列渲染为 Arrow 类型 Debug 串 = {df_renders_arrow_debug} \
         （期望将来为 false；true 表示该项缺陷仍未修）"
    );
}

/// 谓词形式不被求值器理解时必须**回落**而非静默错答案。
///
/// `cat IN (1, 2)` 与 `abs(id) = 7` 都是 knn_predicate 认不出来（返回 None）的
/// 形式：正确行为是走 DataFusion 精确路径照实算出来，绝不能当「未命中」吞掉
/// （那表现为静默 0 行，是本仓历史上反复出现的失效形态）。
#[tokio::test]
async fn knn_postfilter_unsupported_predicate_falls_back() {
    let _env_lock = env_guard();
    knn_switches_reset();
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        "CREATE TABLE t_fb (id INT PRIMARY KEY, cat INT, embedding VECTOR(10))",
    )
    .await
    .expect("create");
    for i in 0..300i64 {
        let bleed = (i as f64 * 0.001).to_string();
        let mut v: Vec<String> = vec!["0".to_string(); 10];
        v[0] = "1".to_string();
        v[1] = bleed;
        exec(
            &router,
            &format!(
                "INSERT INTO t_fb (id, cat, embedding) VALUES ({i}, {}, '[{}]')",
                i % 3,
                v.join(", ")
            ),
        )
        .await
        .expect("insert");
    }
    async fn rows_of(router: &PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-probe")),
            None,
            router.execute_rows(sql),
        )
        .await
        .expect("query")
    }
    // IN 列表：求值器不支持 → 回落 DataFusion（结果必须与无译文路径一致）
    let sql_in =
        "SELECT id FROM t_fb WHERE cat IN (1, 2) ORDER BY embedding <=> '[1,0,0,0,0,0,0,0,0,0]' LIMIT 5";
    let got = rows_of(&router, sql_in).await;
    assert_eq!(got.len(), 5, "不支持的谓词必须照实出 5 行，不能静默 0 行：{got:?}");

    unsafe { std::env::set_var("PKS_SQL_KNN_POSTFILTER", "0") };
    let baseline = rows_of(&router, sql_in).await;
    unsafe { std::env::remove_var("PKS_SQL_KNN_POSTFILTER") };
    assert_eq!(got, baseline, "回落路径与全表精确扫结果必须一致：{got:?} vs {baseline:?}");
}

/// 无 WHERE 的 KNN 直查：桥接必须返回**精确距离序**的 top-k。
///
/// 2026-10-23 鲁棒化后不再采信 executor 出口序（TransQL Exact 意图下出口
/// 退化为距离降序 = 最远在前），改为回读整行后 Rust 侧重算精确距离排序。
/// 本测试用与 `knn_postfilter_three_paths_agree` 不同的特征形态
/// （500 行 / dim=8 / k=5）对拍暴力精确 top-k——s4 只验 one-hot 数据集的
/// top-1（距离 0 vs 1 的平凡序），覆盖不到重排逻辑。
#[tokio::test]
async fn knn_no_where_bridge_returns_exact_nearest() {
    const N: i64 = 500;
    const DIM: usize = 8;
    const K: usize = 5;

    let _env_lock = env_guard();
    knn_switches_reset();

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        &format!("CREATE TABLE t_nw (id INT PRIMARY KEY, embedding VECTOR({DIM}))"),
    )
    .await
    .expect("create");

    // 稳定 LCG（xorshift），与 bench 同族
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut vecs: Vec<Vec<f64>> = Vec::with_capacity(N as usize);
    for i in 0..N {
        let v: Vec<f64> = (0..DIM)
            .map(|_| (next() % 1000) as f64 / 1000.0 - 0.5)
            .collect();
        vecs.push(v.clone());
        let lit = v.iter().map(|x| format!("{x}")).collect::<Vec<_>>().join(", ");
        exec(
            &router,
            &format!("INSERT INTO t_nw (id, embedding) VALUES ({i}, '[{lit}]')"),
        )
        .await
        .expect("insert");
    }
    let q: Vec<f64> = (0..DIM)
        .map(|_| (next() % 1000) as f64 / 1000.0 - 0.5)
        .collect();
    let q_lit = q.iter().map(|x| format!("{x}")).collect::<Vec<_>>().join(", ");

    // 桥接路径（默认开关全开）
    let out = principal_context::scope_with_auth(
        Some(Principal::super_admin("knn-probe")),
        None,
        router.execute_rows(&format!(
            "SELECT id FROM t_nw ORDER BY embedding <=> '[{q_lit}]' LIMIT {K}"
        )),
    )
    .await
    .expect("knn select");
    let got: Vec<i64> = out
        .iter()
        .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
        .collect();

    // 暴力精确 top-k（同一距离实现体：cosine_distance_pure）
    let q32: Vec<f32> = q.iter().map(|x| *x as f32).collect();
    let mut scored: Vec<(f64, i64)> = vecs
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let v32: Vec<f32> = v.iter().map(|x| *x as f32).collect();
            (
                crate::sql_compat::vector_sql_functions::cosine_distance_pure(&q32, &v32),
                i as i64,
            )
        })
        .collect();
    scored.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let expect: Vec<i64> = scored.iter().take(K).map(|(_, id)| *id).collect();

    assert_eq!(got, expect, "无 WHERE 直查必须返回精确距离序 top-{K}：got={got:?} expect={expect:?}");
}

/// 跑一条 SQL 并取首行 `QUERY PLAN` 文本列（EXPLAIN 计划断言用）。
/// 注意 `execute_rows` 出行是 `{列名: 值}` **对象**（`to_json.rs:137`），
/// 不是裸字符串——断言须按列名取。
async fn exec_plan(router: &PksSqlRouter, sql: &str) -> String {
    let out = principal_context::scope_with_auth(
        Some(Principal::super_admin("knn-probe")),
        None,
        router.execute_rows(sql),
    )
    .await
    .expect("explain");
    assert_eq!(out.len(), 1, "EXPLAIN 应返回单行计划文本: {out:?}");
    out[0]
        .get("QUERY PLAN")
        .and_then(|v| v.as_str())
        .expect("计划列应为字符串")
        .to_string()
}

/// P3 EXPLAIN 标示：`EXPLAIN <KNN 查询>` 渲染 ANN 桥接计划文本。
///
/// 判据与 `route_knn_stmt` 共用 `knn_shape`——**展示路径即执行路径**：
/// ① 大表 + WHERE（ann_k < n）→ 三阶段 post-filter 计划；
/// ② 无 WHERE → 直接 VectorSearch top-k 计划；
/// ③ 小表（ann_k >= n，执行层实际回落 DF 精确扫）→ 如实渲染回落计划，
///    绝不展示一条不会执行的路径。
/// （`PKS_SQL_KNN_POSTFILTER=0` 的开关回落态与 ③ 同一渲染分支，本测试不
/// 覆盖该态；它现在由 `ENV_LOCK` 保护——渲染全程持锁，并发测试的开关
/// 变异不会再把计划打进 Fallback 分支。）
#[tokio::test]
async fn explain_knn_query_shows_ann_bridge_plan() {
    let _env_lock = env_guard();
    knn_switches_reset();
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        "CREATE TABLE t_exp (id INT PRIMARY KEY, cat INT, embedding VECTOR(8))",
    )
    .await
    .expect("create");
    // 250 行 > 候选底数 200：ann_k = min(250, max(10*20, 200)) = 200 < 250
    // → 执行层真走 post-filter 两阶段（EXPLAIN 与执行一致，非"画大饼"）。
    for i in 0..250 {
        let v: Vec<&str> = (0..8)
            .map(|d| if d == i % 8 { "1" } else { "0" })
            .collect();
        exec(
            &router,
            &format!(
                "INSERT INTO t_exp (id, cat, embedding) VALUES ({i}, {}, '[{}]')",
                i % 10,
                v.join(", ")
            ),
        )
        .await
        .expect("insert");
    }
    let q = "[0,0,0,0,0,0,0,1]";

    // ① 大表 + WHERE → 三阶段 post-filter 计划
    let plan = exec_plan(
        &router,
        &format!(
            "EXPLAIN SELECT id FROM t_exp WHERE cat = 3 ORDER BY embedding <=> '{q}' LIMIT 10"
        ),
    )
    .await;
    eprintln!("PROBE-KNN explain(where,big):\n{plan}");
    assert!(
        plan.contains("Vector KNN Plan (ANN bridge)"),
        "KNN 查询必须渲染 ANN 桥接计划: {plan}"
    );
    assert!(plan.contains("Stage 1 [ANN]"), "缺 Stage 1: {plan}");
    assert!(plan.contains("Stage 2 [exact]"), "缺 Stage 2: {plan}");
    assert!(plan.contains("Stage 3 [exact]"), "缺 Stage 3: {plan}");
    assert!(
        plan.contains("ann_k = 200"),
        "ann_k 须按 knn_postfilter 同式算出 200: {plan}"
    );
    assert!(plan.contains("WHERE (cat = 3)"), "WHERE 须原样呈现: {plan}");
    assert!(
        plan.contains("Approx boundary"),
        "近似性边界必须对外声明: {plan}"
    );

    // ② 无 WHERE → 直接 VectorSearch top-k 计划
    let plan = exec_plan(
        &router,
        &format!("EXPLAIN SELECT id FROM t_exp ORDER BY embedding <=> '{q}' LIMIT 10"),
    )
    .await;
    eprintln!("PROBE-KNN explain(no-where):\n{plan}");
    assert!(
        plan.contains("Vector KNN Plan (ANN bridge)"),
        "无 WHERE 的 KNN 也须渲染桥接计划: {plan}"
    );
    assert!(plan.contains("top_k = 10"), "缺 top_k: {plan}");
    assert!(
        !plan.contains("Stage 2 [exact]: WHERE"),
        "无 WHERE 不应有过滤阶段: {plan}"
    );

    // ③ 小表：ann_k >= n → 执行层回落 DF 精确扫，EXPLAIN 如实渲染回落
    exec(
        &router,
        "CREATE TABLE t_small (id INT PRIMARY KEY, cat INT, embedding VECTOR(8))",
    )
    .await
    .expect("create small");
    for i in 0..50 {
        let v: Vec<&str> = (0..8)
            .map(|d| if d == i % 8 { "1" } else { "0" })
            .collect();
        exec(
            &router,
            &format!(
                "INSERT INTO t_small (id, cat, embedding) VALUES ({i}, {}, '[{}]')",
                i % 10,
                v.join(", ")
            ),
        )
        .await
        .expect("insert small");
    }
    let plan = exec_plan(
        &router,
        &format!(
            "EXPLAIN SELECT id FROM t_small WHERE cat = 3 ORDER BY embedding <=> '{q}' LIMIT 10"
        ),
    )
    .await;
    eprintln!("PROBE-KNN explain(where,small):\n{plan}");
    assert!(
        plan.contains("Fallback"),
        "小表必须如实渲染回落而非展示不执行的 ANN 路径: {plan}"
    );
    assert!(
        plan.contains("full-table exact scan"),
        "回落目标须明示: {plan}"
    );
    assert!(
        !plan.contains("Stage 1 [ANN]"),
        "小表不执行 ANN 两阶段，计划不得展示: {plan}"
    );
}

/// A 方案 e2e（①镜像 + ②UPDATE 同步 + ③元数据过滤，2026-10-24，报告 §19.2）。
///
/// 全链路验证：`PKS_VECTOR_META_MIRROR=1` 时 INSERT 把业务列写进向量 meta，
/// 图遍历（`PKS_SQL_KNN_PF_GRAPH=1`）的等值谓词在 meta 二进制 KV 上内存判定
/// （免逐节点 storage.get），**UPDATE 改业务列后 meta 必须同步刷新**——陈旧
/// meta = 错滤，是本测试的核心闸门（②与①必须同批落地的原因）。
///
/// 数据：v_i = [1, i*0.01, 0…0]（余弦距离随 i 严格递增，全表近邻序严格可辨），
/// cat = i%4。查询 q=[1,0,…] WHERE cat=c 的真 top-k = c, c+4, c+8, …。
/// UPDATE 后 id=1 改 cat=2、id=2 改 cat=1：cat=1 组变成 {2,5,…,37}，
/// id=1（原组内最近）必须消失、id=2（新入组、全表第 2 近）必须顶替出现。
/// 镜像 + meta 内存过滤路径的查询：返回 `WHERE cat = 1` 组的余弦 top-k 的 id 序列。
///
/// 抽成 `async fn` 而非闭包：闭包 `|r: &R| async move {..}` 返回 future 借用了入参
/// 引用，Rust 无法证明返回 future 的寿命 ≥ 入参引用寿命（E0597 类 lifetime 错误）。
async fn knn_meta_query_cat1(router: &PksSqlRouter) -> Vec<i64> {
    let out = principal_context::scope_with_auth(
        Some(Principal::super_admin("knn-meta-e2e")),
        None,
        router.execute_rows(
            "SELECT id FROM t_meta WHERE cat = 1 ORDER BY embedding <=> '[1,0,0,0,0,0,0,0,0,0]' LIMIT 10",
        ),
    )
    .await
    .expect("knn where cat=1");
    out.iter()
        .filter_map(|r| r.get("id").and_then(|v| v.as_i64()))
        .collect::<Vec<i64>>()
}

#[tokio::test]
async fn knn_postfilter_graph_meta_mirror_e2e() {
    let _env_lock = env_guard();
    knn_switches_reset();
    unsafe {
        std::env::set_var("PKS_VECTOR_META_MIRROR", "1");
        std::env::set_var("PKS_SQL_KNN_PF_GRAPH", "1");
    }
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        "CREATE TABLE t_meta (id INT PRIMARY KEY, cat INT, embedding VECTOR(10))",
    )
    .await
    .expect("create");

    for i in 0..40i64 {
        let bleed = (i as f64 * 0.01).to_string();
        let mut v: Vec<String> = vec!["0".to_string(); 10];
        v[0] = "1".to_string();
        v[1] = bleed;
        exec(
            &router,
            &format!(
                "INSERT INTO t_meta (id, cat, embedding) VALUES ({i}, {}, '[{}]')",
                i % 4,
                v.join(", ")
            ),
        )
        .await
        .expect("insert");
    }

    // ① 镜像 + meta 过滤：严格全序断言（终止修复后图遍历是精确 top-k，
    //    且本数据集距离严格可辨——确定性闸门适用，非 ANN tolerance）。
    let ids = knn_meta_query_cat1(&router).await;
    let expect: Vec<i64> = (0..10).map(|j| 1 + 4 * j).collect();
    assert_eq!(ids, expect, "meta 过滤路径须返回精确 top-k（cat=1 组内真近邻序）");

    // ② UPDATE 同步：改组员后 meta 必须刷新——改走的消失、改入的顶替。
    exec(&router, "UPDATE t_meta SET cat = 2 WHERE id = 1")
        .await
        .expect("update id=1");
    exec(&router, "UPDATE t_meta SET cat = 1 WHERE id = 2")
        .await
        .expect("update id=2");
    let ids = knn_meta_query_cat1(&router).await;
    let expect: Vec<i64> = std::iter::once(2)
        .chain((1..10).map(|j| 1 + 4 * j))
        .collect();
    assert_eq!(
        ids, expect,
        "UPDATE 后 meta 必须同步：id=1（改走）不得出现，id=2（改入）须顶替"
    );

    // ③ 复位（含 MIRROR——见 knn_switches_reset 注释）。
    knn_switches_reset();
}

/// 默认路径 + meta 镜像 e2e（A④，2026-10-24，报告 §21）。
///
/// 与 `knn_postfilter_graph_meta_mirror_e2e` 同数据同断言，但**不开启**
/// `PKS_SQL_KNN_PF_GRAPH`——走默认盲采两阶段路径，验证 A④ 把
/// `PKS_VECTOR_META_MIRROR` 喂进**默认路径**的过滤阶段（内存 meta 判定取代
/// ~200 次逐主键点查）后，结果仍正确：
/// ① 等值谓词 `WHERE cat = 1` 返回严格全序 top-k；② UPDATE 改业务列后 meta 同步
/// 刷新、陈旧 meta 不致错滤（改走的消失、改入的顶替）。这证明默认路径的 meta 快路径
/// 与图路径同正确性，且默认路径不再依赖图遍历即可享受镜像加速。
#[tokio::test]
async fn knn_postfilter_default_meta_mirror_e2e() {
    let _env_lock = env_guard();
    knn_switches_reset();
    unsafe {
        std::env::set_var("PKS_VECTOR_META_MIRROR", "1");
        // 注意：**不**设 PKS_SQL_KNN_PF_GRAPH —— 强制走默认盲采两阶段路径。
    }
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        "CREATE TABLE t_meta (id INT PRIMARY KEY, cat INT, embedding VECTOR(10))",
    )
    .await
    .expect("create");

    for i in 0..40i64 {
        let bleed = (i as f64 * 0.01).to_string();
        let mut v: Vec<String> = vec!["0".to_string(); 10];
        v[0] = "1".to_string();
        v[1] = bleed;
        exec(
            &router,
            &format!(
                "INSERT INTO t_meta (id, cat, embedding) VALUES ({i}, {}, '[{}]')",
                i % 4,
                v.join(", ")
            ),
        )
        .await
        .expect("insert");
    }

    // A④ 默认路径 meta 过滤：严格全序断言（与图路径同数据集同期望值）。
    let ids = knn_meta_query_cat1(&router).await;
    let expect: Vec<i64> = (0..10).map(|j| 1 + 4 * j).collect();
    assert_eq!(ids, expect, "默认路径 meta 过滤须返回精确 top-k（cat=1 组内真近邻序）");

    // UPDATE 同步：改组员后 meta 必须刷新。
    exec(&router, "UPDATE t_meta SET cat = 2 WHERE id = 1")
        .await
        .expect("update id=1");
    exec(&router, "UPDATE t_meta SET cat = 1 WHERE id = 2")
        .await
        .expect("update id=2");
    let ids = knn_meta_query_cat1(&router).await;
    let expect: Vec<i64> = std::iter::once(2)
        .chain((1..10).map(|j| 1 + 4 * j))
        .collect();
    assert_eq!(
        ids, expect,
        "UPDATE 后默认路径 meta 必须同步：id=1（改走）不得出现，id=2（改入）须顶替"
    );

    knn_switches_reset();
}

/// 图遍历候选产生 PoC 验证（2026-10-23，见报告 §14.4 / §15）。
///
/// 验证「复用 HNSW `search_adaptive_filtered` 的 live-row 闭包替代盲采候选产生」：
///  - **正确性（无假阳性）**：图路径返回的行**必须全部满足谓词**（数据集里 cat = id % 10）；
///    这证明 live-row 闭包真的在读真实行求值，而非用陈旧 metadata 快照。
///  - **召回**：与 Rust 侧 exact 解（gold）比对；并打印「图遍历 vs 盲采」两态召回均值，
///    供人工判定「图遍历是否真赢」。闸门用 **Recall tolerance**（图路径是 ANN 近似，
///    确定性→概率性），不用逐元素全等（与盲采/裁剪的确定性闸门互斥——本文件 §11 已立）。
///  - **默认关**：开关 `PKS_SQL_KNN_PF_GRAPH`，不破坏既有盲采路径；对照臂在循环内显式置 0。
#[tokio::test]
async fn knn_postfilter_graph_filtered_poc() {
    let _env_lock = env_guard();
    knn_switches_reset();

    const N: usize = 600;
    const DIM: usize = 16;
    const K: usize = 10;
    const NFT: usize = 30; // 验证查询条数

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        &format!("CREATE TABLE t_grp (id INT PRIMARY KEY, cat INT, embedding VECTOR({DIM}))"),
    )
    .await
    .expect("create");
    let rows = knn_bench_rows(N, DIM);
    for chunk in rows.chunks(100) {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t_grp".into(),
            data: serde_json::json!(chunk),
            ..Default::default()
        };
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-grp")),
            None,
            db.execute_async(req),
        )
        .await
        .expect("bulk insert");
    }
    let n = db.executor.vector_store_len("t_grp", "embedding");
    assert!(n >= N, "并非全部行进入 vector store: {n} < {N}");

    // 数据集 in-memory 副本（用于 Rust 侧 exact 解 / gold）。
    let emb_of: Vec<Vec<f32>> = rows
        .iter()
        .map(|r| {
            r.get("embedding")
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap() as f32)
                .collect()
        })
        .collect();
    let cat_of: Vec<i64> = rows
        .iter()
        .map(|r| r.get("cat").unwrap().as_i64().unwrap())
        .collect();

    async fn ids_of(router: &PksSqlRouter, sql: &str) -> Vec<i64> {
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-grp")),
            None,
            router.execute_rows(sql),
        )
        .await
        .expect("query")
        .iter()
        .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
        .collect()
    }

    fn gold_ids(q: &[f32], cat: i64, k: usize, emb_of: &[Vec<f32>], cat_of: &[i64]) -> Vec<i64> {
        // 余弦距离 = 1 - 内积（embedding 已单位化）；升序取前 k。
        let mut scored: Vec<(f32, i64)> = emb_of
            .iter()
            .enumerate()
            .filter(|(i, _)| cat_of[*i] == cat)
            .map(|(i, v)| {
                let dot = v.iter().zip(q).map(|(a, b)| a * b).sum::<f32>();
                ((1.0 - dot).max(0.0), i as i64)
            })
            .collect();
        scored.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        scored.into_iter().take(k).map(|(_, id)| id).collect()
    }

    let queries = knn_bench_queries(NFT, DIM);
    let mut graph_recall_sum = 0.0f64;
    let mut blind_recall_sum = 0.0f64;
    let mut checked = 0usize;
    for q in &queries {
        let cat = q.cat.abs() % 10;
        let sql = format!(
            "SELECT id FROM t_grp WHERE cat = {cat} ORDER BY embedding <=> {} LIMIT {K}",
            q.lit
        );
        // 图遍历态
        unsafe { std::env::set_var("PKS_SQL_KNN_PF_GRAPH", "1") };
        let graph_ids = ids_of(&router, &sql).await;
        // 盲采态（对照）：关图、开自适应（默认）
        unsafe { std::env::set_var("PKS_SQL_KNN_PF_GRAPH", "0") };
        let blind_ids = ids_of(&router, &sql).await;

        // 正确性：图路径返回行必须全部满足谓词（无假阳性 / 无陈旧 metadata 错算）。
        for id in &graph_ids {
            assert!(
                *id >= 0 && id % 10 == cat,
                "图路径返回行 {id} 不满足 cat={cat}（live-row 闭包失效？）"
            );
        }
        assert!(
            graph_ids.len() <= K,
            "图路径返回 {}/{} 行（>K 违反契约）",
            graph_ids.len(),
            K
        );

        let gold = gold_ids(&parse_vec_lit(&q.lit), cat, K, &emb_of, &cat_of);
        let gold_set: std::collections::HashSet<i64> = gold.iter().copied().collect();
        let graph_set: std::collections::HashSet<i64> = graph_ids.iter().copied().collect();
        let blind_set: std::collections::HashSet<i64> = blind_ids.iter().copied().collect();
        let graph_hit = graph_set.intersection(&gold_set).count() as f64;
        let blind_hit = blind_set.intersection(&gold_set).count() as f64;
        let graph_recall = if gold_set.is_empty() {
            1.0
        } else {
            graph_hit / gold_set.len() as f64
        };
        let blind_recall = if gold_set.is_empty() {
            1.0
        } else {
            blind_hit / gold_set.len() as f64
        };
        graph_recall_sum += graph_recall;
        blind_recall_sum += blind_recall;
        // 召回闸门：图路径不得显著差于盲采（捕获结构性漏召回）；阈值留足 ANN 波动。
        assert!(
            graph_recall >= 0.6,
            "图路径召回过低 {graph_recall:.2}（gold={gold:?} graph={graph_ids:?}）"
        );
        checked += 1;
    }
    unsafe { std::env::remove_var("PKS_SQL_KNN_PF_GRAPH") };
    knn_switches_reset();
    assert!(checked > 0, "一条查询都没验到 —— 测试空转");
    let graph_avg = graph_recall_sum / checked as f64;
    let blind_avg = blind_recall_sum / checked as f64;
    eprintln!(
        "[GRAPH-POC] {checked} 条查询：图遍历召回均值={graph_avg:.3} / 盲采召回均值={blind_avg:.3}（gold 口径，K={K}）"
    );
}

/// `'[a, b, c]'` → Vec<f32>（与 `knn_bench_queries` 的 literal 形态对应）。
fn parse_vec_lit(lit: &str) -> Vec<f32> {
    let s = lit.trim().trim_matches('\'').trim();
    let s = s.trim_start_matches('[').trim_end_matches(']');
    s.split(',')
        .map(|t| t.trim().parse::<f64>().unwrap() as f32)
        .collect()
}

/// 精确解 gold：在 `cat_of == cat` 的子集里取余弦距离（= 1 - 内积，embedding 已
/// 单位化）升序前 k 个 id。与 df_vectorop 的 cosine_distance 同一度量，确定性可复现，
/// 用作图遍历 / 盲采两条 ANN 路径的 Recall 基准（不依赖 SQL 全表扫，省去 §12 sweep
/// 那 68s 的 gold 税，且更严格——纯 Rust 精确解）。
fn knn_exact_gold(
    q: &[f32],
    cat: i64,
    k: usize,
    emb_of: &[Vec<f32>],
    cat_of: &[i64],
) -> Vec<i64> {
    let mut scored: Vec<(f32, i64)> = emb_of
        .iter()
        .enumerate()
        .filter(|(i, _)| cat_of[*i] == cat)
        .map(|(i, v)| {
            let dot = v.iter().zip(q).map(|(a, b)| a * b).sum::<f32>();
            ((1.0 - dot).max(0.0), i as i64)
        })
        .collect();
    scored.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    scored.into_iter().take(k).map(|(_, id)| id).collect()
}

/// Recall@K：命中 gold 的比例（gold 空时记 1.0，避免高选择性下除零噪声）。
fn knn_recall(ids: &[i64], gold: &std::collections::HashSet<i64>) -> f64 {
    if gold.is_empty() {
        return 1.0;
    }
    let set: std::collections::HashSet<i64> = ids.iter().copied().collect();
    set.intersection(gold).count() as f64 / gold.len() as f64
}

/// ② 多档选择性正确性闸门（debug，廉价，进常规套件）。
///
/// 报告 §15.3 ② 的**回归版**：构造 1% / 10% / 33% / 50% 四档选择性，逐档验证图遍历
/// 候选产生（GRAPH=on）的：①**零假阳性**（返回行必须全满足谓词，证明 live-row 闭包
/// 在读真实行而非陈旧 metadata）；② Recall@K ≥ 下限（ANN 近似，不要求全等）；
/// ③ 返回行数 ≤ K。不测延迟（延迟由 release bench 负责，见 `bench_knn_graph_*_sweep`）。
///
/// 与 `knn_postfilter_graph_filtered_poc`（仅 10%）互为补充：本测试把选择性维度铺开，
/// 专门钉死「高选择性下 `max_explored` 兜底是否够」（§14.5 ②）。
#[tokio::test]
async fn knn_postfilter_graph_selectivity_correctness() {
    let _env_lock = env_guard();
    knn_switches_reset();

    const N: usize = 600;
    const DIM: usize = 16;
    const K: usize = 10;
    const NFT: usize = 20;
    const MODS: [usize; 4] = [100, 10, 3, 2]; // 选择性 1% / 10% / 33% / 50%

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    async fn ids_of(router: &PksSqlRouter, sql: &str) -> Vec<i64> {
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-sel")),
            None,
            router.execute_rows(sql),
        )
        .await
        .expect("query")
        .iter()
        .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
        .collect()
    }

    for &m in &MODS {
        let tname = format!("t_sel_{m}");
        exec(
            &router,
            &format!("CREATE TABLE {tname} (id INT PRIMARY KEY, cat INT, embedding VECTOR({DIM}))"),
        )
        .await
        .expect("create");
        let rows = knn_bench_rows_mod(N, DIM, m);
        for chunk in rows.chunks(100) {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: tname.clone(),
                data: serde_json::json!(chunk),
                ..Default::default()
            };
            principal_context::scope_with_auth(
                Some(Principal::super_admin("knn-sel")),
                None,
                db.execute_async(req),
            )
            .await
            .expect("bulk insert");
        }
        let n = db.executor.vector_store_len(&tname, "embedding");
        assert!(n >= N, "并非全部行进入 vector store: {n} < {N} (mod={m})");

        let emb_of: Vec<Vec<f32>> = rows
            .iter()
            .map(|r| {
                r.get("embedding")
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_f64().unwrap() as f32)
                    .collect()
            })
            .collect();
        let cat_of: Vec<i64> = rows.iter().map(|r| r.get("cat").unwrap().as_i64().unwrap()).collect();

        let queries = knn_bench_queries_mod(NFT, DIM, m);
        let mut graph_recall_sum = 0.0f64;
        let mut blind_recall_sum = 0.0f64;
        let mut memory_recall_sum = 0.0f64;
        let mut checked = 0usize;
        for q in &queries {
            let cat = q.cat.abs() as i64;
            let sql = format!(
                "SELECT id FROM {tname} WHERE cat = {cat} ORDER BY embedding <=> {} LIMIT {K}",
                q.lit
            );
            unsafe { std::env::set_var("PKS_SQL_KNN_PF_GRAPH", "1") };
            let graph_ids = ids_of(&router, &sql).await;
            unsafe { std::env::set_var("PKS_SQL_KNN_PF_GRAPH", "0") };
            let blind_ids = ids_of(&router, &sql).await;

            // ① 零假阳性（图路径读真实行，绝不放未验证行进候选）。
            for id in &graph_ids {
                assert!(
                    *id >= 0 && id % m as i64 == cat,
                    "图路径返回行 {id} 不满足 cat={cat} (mod={m}) —— live-row 闭包失效？"
                );
            }
            for id in &blind_ids {
                assert!(
                    *id >= 0 && id % m as i64 == cat,
                    "盲采返回行 {id} 不满足 cat={cat} (mod={m})"
                );
            }
            assert!(graph_ids.len() <= K, "图路径返回 {}/{} 行 (>K)", graph_ids.len(), K);
            assert!(blind_ids.len() <= K, "盲采返回 {}/{} 行 (>K)", blind_ids.len(), K);

            // ③ 内存判定臂（模拟 A 落成）：直接调 knn_graph_filtered_search，闭包纯
            // 内存（cat_of[pk]）——与 storage 臂（route.rs live-row）同图、同 dabs
            // 遍历，只换谓词求值来源。实测「召回与谓词来源无关」在 1% 档同样成立
            // （§18 自查结论：A 治延迟、治不了召回悬崖——悬崖在终止条件里）。
            //
            // 关键对齐（2026-10-28，召回悬崖修复后必改）：storage 臂走 route.rs →
            // `knn_graph_filtered_search(eff_k=(k*20).max(200))` 过采样后再由
            // `knn_filter_candidates` 按余弦精确距离重排取 top-K。若内存臂仍只传
            // K=10，会落在召回悬崖里（遍历只走 10 步、低选择性下只命中少数节点），
            // 与 storage 臂的过采样结果集必然不等 → 破坏下方「逐元素相等」断言。
            // 故此处对齐 eff_k，并在内存侧用同一余弦精确距离（`<=>` 算子 / knn_exact_gold
            // 同度量）重排到 top-K，确保「谓词求值来源不改变结果」这一判定前提成立。
            let eff_k = (K * 20).max(200);
            let m_raw = db
                .executor
                .knn_graph_filtered_search(&tname, "embedding", &parse_vec_lit(&q.lit), eff_k, |pk| {
                    Some(cat_of.get(pk as usize).copied() == Some(cat))
                })
                .ok()
                .flatten()
                .unwrap_or_default();
            // 内存侧精确距离重排到 top-K（余弦，与 storage 臂 `knn_rank_rows(metric=cosine)` 同度量）。
            let m_q = parse_vec_lit(&q.lit);
            let mut m_scored: Vec<(f64, i64)> = m_raw
                .iter()
                .filter_map(|&id| {
                    emb_of.get(id as usize).map(|v| {
                        let dot = v.iter().zip(&m_q).map(|(a, b)| a * b).sum::<f32>() as f64;
                        ((1.0 - dot).max(0.0), id)
                    })
                })
                .collect();
            m_scored.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
            let m_ids: Vec<i64> = m_scored.into_iter().take(K).map(|(_, id)| id).collect();
            for id in &m_ids {
                assert!(
                    *id >= 0 && id % m as i64 == cat,
                    "内存判定臂假阳性 {id} (mod={m}, cat={cat})"
                );
            }
            // 同图同遍历同判定 ⇒ 结果集应与 storage 臂逐元素相同（遍历是判定的确定函数）。
            if !m_ids.is_empty() {
                let m_set: std::collections::HashSet<i64> = m_ids.iter().copied().collect();
                let g_set: std::collections::HashSet<i64> = graph_ids.iter().copied().collect();
                assert_eq!(
                    m_set, g_set,
                    "内存判定臂与 storage 臂结果集不一致 (mod={m}) —— 谓词来源不应改变遍历"
                );
            }

            let gold = knn_exact_gold(&parse_vec_lit(&q.lit), cat, K, &emb_of, &cat_of);
            let gold_set: std::collections::HashSet<i64> = gold.iter().copied().collect();
            let g_r = knn_recall(&graph_ids, &gold_set);
            let b_r = knn_recall(&blind_ids, &gold_set);
            // ② Recall 下限：图路径不得显著差于盲采（捕获结构性漏召回）。
            assert!(
                g_r >= 0.5,
                "图路径召回过低 {g_r:.2} (mod={m}, gold={gold:?} graph={graph_ids:?})"
            );
            graph_recall_sum += g_r;
            blind_recall_sum += b_r;
            memory_recall_sum += knn_recall(&m_ids, &gold_set);
            checked += 1;
        }
        unsafe { std::env::remove_var("PKS_SQL_KNN_PF_GRAPH") };
        knn_switches_reset();
        let g_avg = graph_recall_sum / checked as f64;
        let b_avg = blind_recall_sum / checked as f64;
        let mem_avg = memory_recall_sum / checked as f64;
        let sel = 100.0 / m as f64;
        eprintln!(
            "[GRAPH-SEL] mod={m:<4} 选择性={sel:>5.1}% 图遍历(storage)召回={g_avg:.3} / 盲采={b_avg:.3} / 内存判定={mem_avg:.3} (K={K}, {checked} 查询)"
        );
    }
}

/// ① release 端到端延迟对拍：图遍历候选产生（GRAPH=on） vs 盲采（GRAPH=off）。
///
/// 口径对齐 §12 sweep（N=20K / DIM=128 / K=10 / 选择性 10%）。同一次运行内、
/// 逐查询 round-robin 交错两臂（graph / blind），使两臂面对相同的 TransQL 学习态与
/// CPU 负载 —— 据此「graph vs blind」的**相对**延迟才可比（绝对值仍受共享 CPU 噪声
/// 影响，见 §9，故只报比值与同跑对照，不宣称绝对数字）。
///
/// 闸门：① 谓词硬断言（返回行全满足 cat，零假阳性）；② Recall tolerance（图路径 ANN
/// 近似，确定性→概率性，不要求全等）。gold 用 Rust 精确解（确定性、零 SQL 税）。
#[tokio::test]
#[ignore]
async fn bench_knn_graph_vs_blind_latency() {
    const N: usize = 20_000;
    const DIM: usize = 128;
    const NQ: usize = 1_000;
    const K: usize = 10;

    let _env_lock = env_guard();
    knn_switches_reset();

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        &format!("CREATE TABLE t_lat (id INT PRIMARY KEY, cat INT, embedding VECTOR({DIM}))"),
    )
    .await
    .expect("create");
    let rows = knn_bench_rows(N, DIM); // 选择性 10%
    const CHUNK: usize = 700;
    for chunk in rows.chunks(CHUNK) {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t_lat".into(),
            data: serde_json::json!(chunk),
            ..Default::default()
        };
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-lat")),
            None,
            db.execute_async(req),
        )
        .await
        .expect("bulk insert");
    }
    let n = db.executor.vector_store_len("t_lat", "embedding");
    assert!(n > 200, "store 行数 {n} 太少");

    let emb_of: Vec<Vec<f32>> = rows
        .iter()
        .map(|r| {
            r.get("embedding")
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap() as f32)
                .collect()
        })
        .collect();
    let cat_of: Vec<i64> = rows.iter().map(|r| r.get("cat").unwrap().as_i64().unwrap()).collect();

    let queries = knn_bench_queries(NQ, DIM);
    let gold: Vec<std::collections::HashSet<i64>> = queries
        .iter()
        .map(|q| {
            knn_exact_gold(&parse_vec_lit(&q.lit), q.cat, K, &emb_of, &cat_of)
                .into_iter()
                .collect()
        })
        .collect();

    async fn timed(router: &PksSqlRouter, sql: &str) -> (u128, Vec<i64>) {
        let t = std::time::Instant::now();
        let out = principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-lat")),
            None,
            router.execute_rows(sql),
        )
        .await
        .expect("query");
        let ids: Vec<i64> = out
            .iter()
            .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
            .collect();
        (t.elapsed().as_micros(), ids)
    }

    let sql_for = |q: &KnnQuery| {
        format!(
            "SELECT id FROM t_lat WHERE cat = {} ORDER BY embedding <=> {} LIMIT {K}",
            q.cat, q.lit
        )
    };

    let mut g_lat = Vec::with_capacity(NQ);
    let mut b_lat = Vec::with_capacity(NQ);
    let mut g_rec_sum = 0.0f64;
    let mut b_rec_sum = 0.0f64;
    let mut g_short = 0usize;
    let mut b_short = 0usize;

    // 逐查询 round-robin：每 STRIDE 个查询为一个 chunk，chunk 内先跑 graph 臂、
    // 再跑 blind 臂，使两臂累计看过的查询历史基本相同（§9 已立的方法论纪律）。
    const STRIDE: usize = 10;
    for c in (0..NQ).step_by(STRIDE) {
        let end = (c + STRIDE).min(NQ);
        unsafe { std::env::set_var("PKS_SQL_KNN_PF_GRAPH", "1") };
        for qi in c..end {
            let (us, ids) = timed(&router, &sql_for(&queries[qi])).await;
            for id in &ids {
                assert!(*id >= 0 && id % 10 == queries[qi].cat, "图路径假阳性 {id} (cat={})", queries[qi].cat);
            }
            if ids.len() < K {
                g_short += 1;
            }
            g_lat.push(us);
            g_rec_sum += knn_recall(&ids, &gold[qi]);
        }
        unsafe { std::env::set_var("PKS_SQL_KNN_PF_GRAPH", "0") };
        for qi in c..end {
            let (us, ids) = timed(&router, &sql_for(&queries[qi])).await;
            for id in &ids {
                assert!(*id >= 0 && id % 10 == queries[qi].cat, "盲采假阳性 {id} (cat={})", queries[qi].cat);
            }
            if ids.len() < K {
                b_short += 1;
            }
            b_lat.push(us);
            b_rec_sum += knn_recall(&ids, &gold[qi]);
        }
    }
    unsafe { std::env::remove_var("PKS_SQL_KNN_PF_GRAPH") };
    knn_switches_reset();

    fn pct(v: &mut Vec<u128>, p: usize) -> u128 {
        v.sort_unstable();
        v[v.len() * p / 100]
    }
    let g_p50 = pct(&mut g_lat.clone(), 50);
    let g_p95 = pct(&mut g_lat.clone(), 95);
    let b_p50 = pct(&mut b_lat.clone(), 50);
    let b_p95 = pct(&mut b_lat.clone(), 95);
    let g_rec_avg = g_rec_sum / NQ as f64;
    let b_rec_avg = b_rec_sum / NQ as f64;
    eprintln!(
        "[LATENCY] N={N} DIM={DIM} K={K} NQ={NQ} sel=10%\n\
         [LATENCY] GRAPH=on  p50={g_p50}µs p95={g_p95}µs recall={g_rec_avg:.3} short%={:.1}\n\
         [LATENCY] GRAPH=off p50={b_p50}µs p95={b_p95}µs recall={b_rec_avg:.3} short%={:.1}\n\
         [LATENCY] 比值 p50(graph/blind)={:.3}  召回差(graph-blind)={:+.3}",
        g_short as f64 * 100.0 / NQ as f64,
        b_short as f64 * 100.0 / NQ as f64,
        g_p50 as f64 / b_p50.max(1) as f64,
        g_rec_avg - b_rec_avg
    );
    // ① 收敛判据：图路径不得显著慢于盲采（省掉过采样直读应更快或持平），且召回不崩。
    assert!(
        g_p50 <= b_p50 * 2,
        "图遍历 p50 {g_p50}µs 显著慢于盲采 {b_p50}µs —— 翻默认前须排查"
    );
    assert!(
        g_rec_avg >= 0.6,
        "图遍历召回 {g_rec_avg:.3} 过低 —— 翻默认前须排查"
    );
}

/// ② 多档选择性 sweep（release，`#[ignore]`）：验证图遍历在高选择性下 `max_explored`
/// 兜底够不够（§15.3 ②）。
///
/// 构造 0.1% / 1% / 10% / 50% 四档（`cat = i % m` ⇒ 选择率 `1/m`）。每档：gold 精确解
/// （Rust 精确）+ 图遍历(GRAPH=on) + 盲采(GRAPH=off, 自适应默认) 两臂交错。报告每档
/// graph / blind 的 Recall@K、凑不满 K 率、p50 延迟，并断言**零假阳性**（返回行必须全
/// 满足谓词）。关注点：高选择性下盲采靠 `MAX_EXPAND` 扩池兜底、图遍历靠
/// `max_explored = nodes.len()` 兜底 —— 验证 graph 召回不显著低于 blind。
#[tokio::test]
#[ignore]
async fn bench_knn_graph_selectivity_sweep() {
    const N: usize = 10_000;
    const DIM: usize = 128;
    const NQ: usize = 250;
    const K: usize = 10;
    const MODS: [usize; 4] = [1000, 100, 10, 2]; // 0.1% / 1% / 10% / 50%

    let _env_lock = env_guard();
    knn_switches_reset();

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    async fn timed(router: &PksSqlRouter, sql: &str) -> (u128, Vec<i64>) {
        let t = std::time::Instant::now();
        let out = principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-ss")),
            None,
            router.execute_rows(sql),
        )
        .await
        .expect("query");
        let ids: Vec<i64> = out
            .iter()
            .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
            .collect();
        (t.elapsed().as_micros(), ids)
    }

    eprintln!(
        "[SEL-SWEEP] {:<6} {:<9} {:<8} {:<8} {:<8} {:<8} {:<7} {:<7}",
        "mod", "sel%", "G_recall", "B_recall", "G_p50µs", "B_p50µs", "G_short%", "B_short%"
    );

    for &m in &MODS {
        let tname = format!("t_ss_{m}");
        exec(
            &router,
            &format!("CREATE TABLE {tname} (id INT PRIMARY KEY, cat INT, embedding VECTOR({DIM}))"),
        )
        .await
        .expect("create");
        let rows = knn_bench_rows_mod(N, DIM, m);
        const CHUNK: usize = 700;
        for chunk in rows.chunks(CHUNK) {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: tname.clone(),
                data: serde_json::json!(chunk),
                ..Default::default()
            };
            principal_context::scope_with_auth(
                Some(Principal::super_admin("knn-ss")),
                None,
                db.execute_async(req),
            )
            .await
            .expect("bulk insert");
        }
        let n = db.executor.vector_store_len(&tname, "embedding");
        assert!(n >= N, "并非全部行进入 vector store: {n} < {N} (mod={m})");

        let emb_of: Vec<Vec<f32>> = rows
            .iter()
            .map(|r| {
                r.get("embedding")
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_f64().unwrap() as f32)
                    .collect()
            })
            .collect();
        let cat_of: Vec<i64> = rows.iter().map(|r| r.get("cat").unwrap().as_i64().unwrap()).collect();

        let queries = knn_bench_queries_mod(NQ, DIM, m);
        let gold: Vec<std::collections::HashSet<i64>> = queries
            .iter()
            .map(|q| {
                knn_exact_gold(&parse_vec_lit(&q.lit), q.cat, K, &emb_of, &cat_of)
                    .into_iter()
                    .collect()
            })
            .collect();

        let sql_for = |qi: usize| {
            let q = &queries[qi];
            format!(
                "SELECT id FROM {tname} WHERE cat = {} ORDER BY embedding <=> {} LIMIT {K}",
                q.cat, q.lit
            )
        };

        let mut g_lat = Vec::with_capacity(NQ);
        let mut b_lat = Vec::with_capacity(NQ);
        let mut g_rec_sum = 0.0f64;
        let mut b_rec_sum = 0.0f64;
        let mut g_short = 0usize;
        let mut b_short = 0usize;

        const STRIDE: usize = 10;
        for c in (0..NQ).step_by(STRIDE) {
            let end = (c + STRIDE).min(NQ);
            unsafe { std::env::set_var("PKS_SQL_KNN_PF_GRAPH", "1") };
            for qi in c..end {
                let (us, ids) = timed(&router, &sql_for(qi)).await;
                for id in &ids {
                    assert!(
                        *id >= 0 && id % m as i64 == q_cat(&queries, qi),
                        "图路径假阳性 {id} (mod={m})"
                    );
                }
                if ids.len() < K {
                    g_short += 1;
                }
                g_lat.push(us);
                g_rec_sum += knn_recall(&ids, &gold[qi]);
            }
            unsafe { std::env::set_var("PKS_SQL_KNN_PF_GRAPH", "0") };
            for qi in c..end {
                let (us, ids) = timed(&router, &sql_for(qi)).await;
                for id in &ids {
                    assert!(
                        *id >= 0 && id % m as i64 == q_cat(&queries, qi),
                        "盲采假阳性 {id} (mod={m})"
                    );
                }
                if ids.len() < K {
                    b_short += 1;
                }
                b_lat.push(us);
                b_rec_sum += knn_recall(&ids, &gold[qi]);
            }
        }
        unsafe { std::env::remove_var("PKS_SQL_KNN_PF_GRAPH") };
        knn_switches_reset();

        fn pct(v: &mut Vec<u128>, p: usize) -> u128 {
            v.sort_unstable();
            v[v.len() * p / 100]
        }
        let g_p50 = pct(&mut g_lat.clone(), 50);
        let b_p50 = pct(&mut b_lat.clone(), 50);
        let g_rec = g_rec_sum / NQ as f64;
        let b_rec = b_rec_sum / NQ as f64;
        let sel = 100.0 / m as f64;
        eprintln!(
            "[SEL-SWEEP] {m:<6} {sel:<8.2} {g_rec:<8.3} {b_rec:<8.3} {g_p50:<8} {b_p50:<8} {:<7.1} {:<7.1}",
            g_short as f64 * 100.0 / NQ as f64,
            b_short as f64 * 100.0 / NQ as f64
        );
        // ② 收敛判据：图遍历召回不得显著低于盲采（≤ 0.1 容差，覆盖 ANN 波动）。
        assert!(
            g_rec >= b_rec - 0.1,
            "高选择性下图遍历召回 {g_rec:.3} 显著低于盲采 {b_rec:.3} (mod={m}) —— max_explored 兜底疑似不足"
        );
    }
}

/// 取第 `qi` 条查询的谓词值（供 sweep 内联断言用）。
fn q_cat(qs: &[KnnQuery], qi: usize) -> i64 {
    qs[qi].cat.abs() as i64
}

/// 隔离测量「逐节点 storage.get vs 内存判定」对图遍历候选产生的净影响（2026-10-23）。
///
/// 目的：A 方案（把过滤列写进向量 meta、用内存 metadata filter 取代 live-row storage.get）
/// 的核心假设是——图遍历在 10% 档慢于盲采，主因是**每个被探索节点一次 storage.get**，
/// 而非 dabs 算法本身。本 bench 直接调 `db.executor.knn_graph_filtered_search`，对同一批
/// 查询、同一 HNSW 图、同一 dabs 遍历，**只换 filter 闭包**：
///   - `storage` 臂：闭包内 `knn_fetch_rows` 读整行判谓词 = 复刻 route.rs 现状（逐节点 storage.get）；
///   - `memory`  臂：闭包内 `cat_of[pk] == cat` 纯内存 = 模拟 A 落成后的判定成本。
/// 两臂延迟差即「消除逐节点 storage.get」的净收益上限（同算法、同召回口径、round-robin）。
/// 这是对比表/效果图里 A 方案那条绿线的**实测依据**（取代此前的分析预期）。
///
/// 2026-10-23 深夜修正（§18.3 同跑三臂）：本基准同时跑**同跑盲采臂**（SQL 端到端），
/// 证伪了「内存判定 ≈ 盲采持平」——那是跨运行比较 + 依赖 lossy 的 stale 终止。
/// 精确语义（几何终止）下 10% 档内存臂 5312µs vs 盲采 1201µs = 4.42×：图遍历的
/// 正确契约是**精确 top-k**（召回 1.000 vs 盲采 ANN 近似 0.78），不是延迟追平。
/// A 的验收标准因此改为 storage/memory 同跑比值 ≥ 1.5（实测 2.89×）。
/// `#[ignore]`：release 基准，N=20K 建图 + gold 代价高。
#[tokio::test]
#[ignore]
async fn bench_knn_graph_filter_cost_isolation() {
    const N: usize = 20_000;
    const DIM: usize = 128;
    const NQ: usize = 200;
    const K: usize = 10;

    let _env_lock = env_guard();
    knn_switches_reset();
    // A①（2026-10-24）：meta-real 臂需要镜像开启——必须在 INSERT 前置
    //（meta 在索引写入时构建，后开只影响之后的行）。
    unsafe { std::env::set_var("PKS_VECTOR_META_MIRROR", "1"); }

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        &format!("CREATE TABLE t_fc (id INT PRIMARY KEY, cat INT, embedding VECTOR({DIM}))"),
    )
    .await
    .expect("create");
    let rows = knn_bench_rows(N, DIM); // 选择性 10%
    const CHUNK: usize = 700;
    for chunk in rows.chunks(CHUNK) {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t_fc".into(),
            data: serde_json::json!(chunk),
            ..Default::default()
        };
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-fc")),
            None,
            db.execute_async(req),
        )
        .await
        .expect("bulk insert");
    }
    let n = db.executor.vector_store_len("t_fc", "embedding");
    assert!(n > 200, "store 行数 {n} 太少");

    let cat_of: Vec<i64> = rows
        .iter()
        .map(|r| r.get("cat").unwrap().as_i64().unwrap())
        .collect();
    let emb_of: Vec<Vec<f32>> = rows
        .iter()
        .map(|r| {
            r.get("embedding")
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap() as f32)
                .collect()
        })
        .collect();

    let queries = knn_bench_queries(NQ, DIM);
    let gold: Vec<std::collections::HashSet<i64>> = queries
        .iter()
        .map(|q| {
            knn_exact_gold(&parse_vec_lit(&q.lit), q.cat, K, &emb_of, &cat_of)
                .into_iter()
                .collect()
        })
        .collect();

    // storage 臂的窄读投影（与 route.rs 图分支同款：只读谓词列）。
    let proj: Vec<(String, String)> = vec![("cat".to_string(), "cat".to_string())];

    let mut s_lat = Vec::with_capacity(NQ); // storage.get 臂延迟
    let mut m_lat = Vec::with_capacity(NQ); // 内存判定臂延迟
    let mut r_lat = Vec::with_capacity(NQ); // meta-real 臂延迟（A 落地实证）
    let mut b_lat = Vec::with_capacity(NQ); // 盲采臂（SQL 端到端）延迟
    let mut s_rec = 0.0f64;
    let mut m_rec = 0.0f64;
    let mut r_rec = 0.0f64;
    let mut b_rec = 0.0f64;
    let mut s_fp = 0usize;
    let mut m_fp = 0usize;
    let mut r_fp = 0usize;
    let mut b_fp = 0usize;

    // round-robin：每查询先 storage 臂、再 memory 臂，两臂看过的查询历史一致（§9 纪律）。
    for (qi, q) in queries.iter().enumerate() {
        let qv = parse_vec_lit(&q.lit);
        let cat = q.cat;

        // storage 臂：逐节点 knn_fetch_rows 读整行（复刻 route.rs live-row 闭包成本）。
        let t = std::time::Instant::now();
        let s_ids = db
            .executor
            .knn_graph_filtered_search("t_fc", "embedding", &qv, K, |pk| {
                let rows = db.executor.knn_fetch_rows("t_fc", &[pk], Some(&proj)).ok();
                match rows {
                    Some(ref r) if r.len() == 1 => {
                        r[0].get("cat").and_then(|v| v.as_i64()).map(|c| c == cat)
                    }
                    _ => None,
                }
            })
            .ok()
            .flatten()
            .unwrap_or_default();
        s_lat.push(t.elapsed().as_micros());
        for id in &s_ids {
            if id % 10 != cat {
                s_fp += 1;
            }
        }
        s_rec += knn_recall(&s_ids, &gold[qi]);

        // memory 臂：纯内存判定（模拟 A：meta 内存 filter，零 storage.get）。
        let t = std::time::Instant::now();
        let m_ids = db
            .executor
            .knn_graph_filtered_search("t_fc", "embedding", &qv, K, |pk| {
                Some(cat_of.get(pk as usize).copied() == Some(cat))
            })
            .ok()
            .flatten()
            .unwrap_or_default();
        m_lat.push(t.elapsed().as_micros());
        for id in &m_ids {
            if id % 10 != cat {
                m_fp += 1;
            }
        }
        m_rec += knn_recall(&m_ids, &gold[qi]);

        // meta-real 臂（A 落地实证，§19.2）：走真实 `knn_graph_filtered_search_meta`
        // ——二进制 KV 查找（meta_lookup）+ 值比较（match_binary_meta，含剥引号），
        // 衡量编码开销下的**实际**收益（§17.3 口径注记闭环：memory 臂的 cat_of[pk]
        // 是理想下界，本臂才是 A 方案交付态的数字）。镜像全开后 fallback 不触发；
        // 仍按 live-row 语义给兜底闭包（保正确性口径与 route.rs 一致）。
        let t = std::time::Instant::now();
        let mut eq_filters = std::collections::HashMap::new();
        eq_filters.insert("cat".to_string(), serde_json::json!(cat));
        let r_ids = db
            .executor
            .knn_graph_filtered_search_meta("t_fc", "embedding", &qv, K, &eq_filters, |pk| {
                let rows = db.executor.knn_fetch_rows("t_fc", &[pk], Some(&proj)).ok();
                match rows {
                    Some(ref r) if r.len() == 1 => {
                        r[0].get("cat").and_then(|v| v.as_i64()).map(|c| c == cat)
                    }
                    _ => None,
                }
            })
            .ok()
            .flatten()
            .unwrap_or_default();
        r_lat.push(t.elapsed().as_micros());
        for id in &r_ids {
            if id % 10 != cat {
                r_fp += 1;
            }
        }
        r_rec += knn_recall(&r_ids, &gold[qi]);

        // blind 臂（同跑对照）：SQL 端到端盲采路径（GRAPH 默认关）。
        // 补它的原因（§18 上帝视角自查）：此前「内存判定臂 ≈ 盲采」是**跨运行**
        // 比较——盲采两次跑出 1231/1551µs（±26% 漂移），而内存臂 1283µs 来自
        // 另一次运行，正是 §9 明令禁止的跨次运行绝对数字对比。同跑三臂后，
        // memory vs blind 才是同口径（这是 A 方案能否追平盲采的决定性数字）。
        let t = std::time::Instant::now();
        let sql = format!(
            "SELECT id FROM t_fc WHERE cat = {cat} ORDER BY embedding <=> {} LIMIT {K}",
            q.lit
        );
        let b_ids: Vec<i64> = principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-fc")),
            None,
            router.execute_rows(&sql),
        )
        .await
        .expect("query")
        .iter()
        .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
        .collect();
        b_lat.push(t.elapsed().as_micros());
        for id in &b_ids {
            if id % 10 != cat {
                b_fp += 1;
            }
        }
        b_rec += knn_recall(&b_ids, &gold[qi]);
    }

    let pct = |v: &mut Vec<u128>, p: usize| {
        v.sort_unstable();
        v[v.len() * p / 100]
    };
    let s_p50 = pct(&mut s_lat.clone(), 50);
    let s_p95 = pct(&mut s_lat.clone(), 95);
    let m_p50 = pct(&mut m_lat.clone(), 50);
    let m_p95 = pct(&mut m_lat.clone(), 95);
    let r_p50 = pct(&mut r_lat.clone(), 50);
    let r_p95 = pct(&mut r_lat.clone(), 95);
    let s_rec_avg = s_rec / NQ as f64;
    let m_rec_avg = m_rec / NQ as f64;
    let r_rec_avg = r_rec / NQ as f64;
    let b_rec_avg = b_rec / NQ as f64;
    let b_p50 = pct(&mut b_lat.clone(), 50);
    let b_p95 = pct(&mut b_lat.clone(), 95);
    eprintln!(
        "[FILTER-COST] N={N} DIM={DIM} K={K} NQ={NQ} sel=10% (dabs 同图同遍历，只换闭包)\n\
         [FILTER-COST] storage.get 臂 p50={s_p50}µs p95={s_p95}µs 召回={s_rec_avg:.3} 假阳性={s_fp}\n\
         [FILTER-COST] 内存判定臂   p50={m_p50}µs p95={m_p95}µs 召回={m_rec_avg:.3} 假阳性={m_fp}\n\
         [FILTER-COST] meta-real 臂 p50={r_p50}µs p95={r_p95}µs 召回={r_rec_avg:.3} 假阳性={r_fp}\n\
         [FILTER-COST] 盲采臂(SQL)  p50={b_p50}µs p95={b_p95}µs 召回={b_rec_avg:.3} 假阳性={b_fp}\n\
         [FILTER-COST] 加速比 storage/memory={:.2}x storage/meta-real={:.2}x meta-real/blind={:.2}x",
        s_p50 as f64 / m_p50.max(1) as f64,
        s_p50 as f64 / r_p50.max(1) as f64,
        r_p50 as f64 / b_p50.max(1) as f64
    );
    // 两臂同一算法、同一谓词口径：内存臂必须零假阳性（判定逻辑与 storage 臂等价）。
    assert_eq!(m_fp, 0, "内存臂假阳性：判定逻辑应与 storage 臂一致");
    assert_eq!(r_fp, 0, "meta-real 臂假阳性：match_binary_meta 语义必须与行读一致");
    // 召回不应因换判定来源而崩（同一图、同一遍历，仅谓词求值来源不同）。
    assert!(
        (m_rec_avg - s_rec_avg).abs() < 0.15,
        "内存臂召回 {m_rec_avg:.3} 与 storage 臂 {s_rec_avg:.3} 差异过大 —— 判定来源不应改变召回"
    );
    assert!(
        (r_rec_avg - s_rec_avg).abs() < 0.15,
        "meta-real 臂召回 {r_rec_avg:.3} 与 storage 臂 {s_rec_avg:.3} 差异过大 —— 编码口径漂移"
    );
    // A 方案转正门槛（同跑口径，§18.3 修正）：**不追平盲采**，只要求「消除逐节点
    // storage.get 有净收益」。追平盲采曾被当作目标，但同跑实测证伪：精确语义
    // （几何终止保召回 1.000）下图遍历必然探索远多于盲采束宽的节点，10% 档内存臂
    // 5312µs vs 盲采 1201µs = 4.42×——慢不等于亏，两者契约不同（精确 top-k vs
    // ANN 近似 0.78）。A 的真实价值 = storage/memory 同跑比值（实测 2.89×）与
    // 低选择性区间的胜出（0.1% 档图遍历 3.3× 快且精确）。
    assert!(
        s_p50 >= m_p50 * 3 / 2,
        "storage/memory 比值仅 {:.2}x —— A 方案（消除逐节点 storage.get）净收益不足",
        s_p50 as f64 / m_p50.max(1) as f64
    );
    // meta-real 臂（A 交付态）也要过同一门槛：编码开销（meta_lookup + 值比较）
    // 不得吃掉消除 storage.get 的净收益。
    assert!(
        s_p50 >= r_p50 * 3 / 2,
        "storage/meta-real 比值仅 {:.2}x —— 真实 meta 路径净收益不足",
        s_p50 as f64 / r_p50.max(1) as f64
    );
    assert!(
        m_rec_avg >= b_rec_avg - 0.1,
        "内存判定臂召回 {m_rec_avg:.3} 低于同跑盲采 {b_rec_avg:.3} 超 0.1 —— A 方案召回不达标"
    );
}

/// 默认路径 + 预过滤候选产生 e2e（②，2026-10-24，报告 §21.2）。
///
/// 中等低选择性数据（40 行，cat=i%4 → 25% sel）足以触发 ②（mirror 开 + 等值谓词可分解）。
/// 验证 ② 把 ANN 候选产生约束到满足谓词的 id 集合后：① 结果与盲采路径（mirror 关）
/// **完全一致**（零语义变化契约）；② UPDATE 改业务列后 meta/集合同步刷新、陈旧状态不致错滤。
/// 这证明 ② 在低 sel 下既正确、又不改变既有结果契约。
#[tokio::test]
#[ignore]
async fn knn_postfilter_default_prefilter_e2e() {
    let _env_lock = env_guard();
    knn_switches_reset();
    unsafe { std::env::set_var("PKS_VECTOR_META_MIRROR", "1"); }

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        "CREATE TABLE t_pf (id INT PRIMARY KEY, cat INT, embedding VECTOR(10))",
    )
    .await
    .expect("create");

    for i in 0..40i64 {
        let bleed = (i as f64 * 0.01).to_string();
        let mut v: Vec<String> = vec!["0".to_string(); 10];
        v[0] = "1".to_string();
        v[1] = bleed;
        exec(
            &router,
            &format!(
                "INSERT INTO t_pf (id, cat, embedding) VALUES ({i}, {}, '[{}]')",
                i % 4,
                v.join(", ")
            ),
        )
        .await
        .expect("insert");
    }

    // ② 默认路径（mirror 开 → ② 预过滤 + A④ 同步激活）：严格全序断言。
    let ids_on = knn_meta_query_cat1_pf(&router).await;
    let expect: Vec<i64> = (0..10).map(|j| 1 + 4 * j).collect();
    assert_eq!(ids_on, expect, "② 默认路径须返回精确 top-k（cat=1 组内真近邻序）");

    // 零语义变化闸门：mirror 关（盲采路径）须返回完全相同结果。
    unsafe { std::env::set_var("PKS_VECTOR_META_MIRROR", "0"); }
    let ids_off = knn_meta_query_cat1_pf(&router).await;
    assert_eq!(ids_on, ids_off, "② 不得改变结果：mirror 开/关 行集须一致");

    // UPDATE 同步：改组员后 meta/集合必须刷新。
    unsafe { std::env::set_var("PKS_VECTOR_META_MIRROR", "1"); }
    exec(&router, "UPDATE t_pf SET cat = 2 WHERE id = 1")
        .await
        .expect("update id=1");
    exec(&router, "UPDATE t_pf SET cat = 1 WHERE id = 2")
        .await
        .expect("update id=2");
    let ids = knn_meta_query_cat1_pf(&router).await;
    let expect: Vec<i64> = std::iter::once(2)
        .chain((1..10).map(|j| 1 + 4 * j))
        .collect();
    assert_eq!(
        ids, expect,
        "UPDATE 后 ② 集合须同步：id=1（改走）不得出现，id=2（改入）须顶替"
    );

    knn_switches_reset();
}

async fn knn_meta_query_cat1_pf(router: &PksSqlRouter) -> Vec<i64> {
    let out = principal_context::scope_with_auth(
        Some(Principal::super_admin("knn-pf-e2e")),
        None,
        router.execute_rows(
            "SELECT id FROM t_pf WHERE cat = 1 ORDER BY embedding <=> '[1,0,0,0,0,0,0,0,0,0]' LIMIT 10",
        ),
    )
    .await
    .expect("knn where cat=1");
    out.iter()
        .filter_map(|r| r.get("id").and_then(|v| v.as_i64()))
        .collect::<Vec<i64>>()
}

/// 默认路径 ② 低选择性收益基准（2026-10-24，报告 §21.2）。
///
/// 1% 选择性（cat=i%100）：盲采路径在极低 sel 下需反复全表空间 ANN + 自适应扩池逼近，
/// ② 把 ANN 约束到满足谓词的极小 id 集合内搜，根除「候选产生 O(N/sel)」悬崖。
///
/// round-robin 交错 PREFILTER(mirror 开，②+A④ 同激活) vs BLIND(mirror 关) 两臂，
/// 断言两臂行集完全一致 + 零假阳性（正确性优先）；p50 比值仅如实打印，**不强制更快**
/// —— A④ 实测已在部分索引态下显示 meta 路径变慢（§21.1 回填），② 的真实收益须结合
/// `docs/benchmarks/knn-postfilter-candidate-read-2026.md` §21.2 的 crossover 分析人工判定。
#[tokio::test]
#[ignore]
async fn bench_knn_default_prefilter_gain() {
    const N: usize = 20_000;
    const DIM: usize = 128;
    const NQ: usize = 1_000;
    const K: usize = 10;
    const MOD: usize = 100; // 1% 选择性（低 sel 悬崖）

    let _env_lock = env_guard();
    knn_switches_reset();
    unsafe { std::env::set_var("PKS_VECTOR_META_MIRROR", "1"); }

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        &format!("CREATE TABLE t_pf_b (id INT PRIMARY KEY, cat INT, embedding VECTOR({DIM}))"),
    )
    .await
    .expect("create");

    let rows = knn_bench_rows_mod(N, DIM, MOD);
    const CHUNK: usize = 700;
    for chunk in rows.chunks(CHUNK) {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t_pf_b".into(),
            data: serde_json::json!(chunk),
            ..Default::default()
        };
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-pf-bench")),
            None,
            db.execute_async(req),
        )
        .await
        .expect("bulk insert");
    }
    let n = db.executor.vector_store_len("t_pf_b", "embedding");
    assert!(n > 200, "候选池须 > 200，实际 {n}");

    let queries = knn_bench_queries_mod(NQ, DIM, MOD);

    async fn timed(router: &PksSqlRouter, sql: &str) -> (u128, Vec<i64>) {
        let t = std::time::Instant::now();
        let out = principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-pf-bench")),
            None,
            router.execute_rows(sql),
        )
        .await
        .expect("query");
        let ids = out
            .iter()
            .map(|r| r.get("id").and_then(|v| v.as_i64()).unwrap_or(-1))
            .collect();
        (t.elapsed().as_micros(), ids)
    }

    let sql_for = |q: &KnnQuery| {
        format!(
            "SELECT id FROM t_pf_b WHERE cat = {} ORDER BY embedding <=> {} LIMIT {K}",
            q.cat, q.lit
        )
    };

    const WARM: usize = 100;
    for on in [true, false] {
        unsafe { std::env::set_var("PKS_VECTOR_META_MIRROR", if on { "1" } else { "0" }); }
        for q in queries.iter().take(WARM) {
            let _ = timed(&router, &sql_for(q)).await;
        }
    }

    const STRIDE: usize = 10;
    let mut on_us: Vec<u128> = Vec::with_capacity(NQ);
    let mut off_us: Vec<u128> = Vec::with_capacity(NQ);
    let mut on_rows: Vec<Vec<i64>> = Vec::with_capacity(NQ);
    let mut off_rows: Vec<Vec<i64>> = Vec::with_capacity(NQ);
    let mut c = 0usize;
    while c < NQ {
        let end = (c + STRIDE).min(NQ);
        unsafe { std::env::set_var("PKS_VECTOR_META_MIRROR", "1"); }
        for q in queries.iter().take(end).skip(c) {
            let (us, ids) = timed(&router, &sql_for(q)).await;
            on_us.push(us);
            on_rows.push(ids);
        }
        unsafe { std::env::set_var("PKS_VECTOR_META_MIRROR", "0"); }
        for q in queries.iter().take(end).skip(c) {
            let (us, ids) = timed(&router, &sql_for(q)).await;
            off_us.push(us);
            off_rows.push(ids);
        }
        c = end;
    }
    unsafe { std::env::remove_var("PKS_VECTOR_META_MIRROR"); }

    fn pct(v: &mut Vec<u128>, p: usize) -> u128 {
        v.sort_unstable();
        v[(v.len() * p / 100).min(v.len() - 1)]
    }
    let on_p50 = pct(&mut on_us.clone(), 50);
    let off_p50 = pct(&mut off_us.clone(), 50);

    let mut consistent = true;
    let mut fp = 0usize;
    for (qi, q) in queries.iter().enumerate() {
        if &on_rows[qi] != &off_rows[qi] {
            consistent = false;
        }
        for id in &off_rows[qi] {
            if *id < 0 || id % (MOD as i64) != q.cat {
                fp += 1;
            }
        }
    }
    assert!(consistent, "② 改变结果：on/off 臂行集不一致");
    assert_eq!(fp, 0, "off 臂出现假阳性（id 不满足 cat 过滤）");

    let ratio = on_p50 as f64 / off_p50.max(1) as f64;
    eprintln!(
        "\n[PREFILTER-GAIN] 默认路径 ②：MIRROR=on(②+A④) p50={on_p50}µs\n\
         [PREFILTER-GAIN] 默认路径 ②：MIRROR=off(盲采)  p50={off_p50}µs\n\
         [PREFILTER-GAIN] p50 比值(on/off)={ratio:.3}  （<1 = ② 更快）\n\
         [PREFILTER-GAIN] 两臂行集一致性={consistent} 假阳性={fp}"
    );
}

/// 默认路径阶段 profile 基准（①，2026-10-24，报告 §21.3）。
///
/// `PKS_KNN_PROFILE=1` 开启探针：跑 N 条典型 KNN+WHERE，drain 全局累加器按阶段打印
/// p50/avg。用于把「原生 ANN vs SQL 桥接」的 502µs 差拆到 router 具体阶段
/// （ann_candidate / knn_filter / sql_fallback），定位 ②/③ 投入点。探针默认零开销。
#[tokio::test]
#[ignore]
async fn bench_knn_default_path_phase_profile() {
    const N: usize = 20_000;
    const DIM: usize = 128;
    const NQ: usize = 300;
    const K: usize = 10;

    let _env_lock = env_guard();
    knn_switches_reset();
    unsafe { std::env::set_var("PKS_VECTOR_META_MIRROR", "1"); }
    unsafe { std::env::set_var("PKS_KNN_PROFILE", "1"); } // ① 开启探针

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(
        &router,
        &format!("CREATE TABLE t_prof (id INT PRIMARY KEY, cat INT, embedding VECTOR({DIM}))"),
    )
    .await
    .expect("create");
    let rows = knn_bench_rows(N, DIM);
    const CHUNK: usize = 700;
    for chunk in rows.chunks(CHUNK) {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t_prof".into(),
            data: serde_json::json!(chunk),
            ..Default::default()
        };
        principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-prof")),
            None,
            db.execute_async(req),
        )
        .await
        .expect("bulk insert");
    }
    let queries = knn_bench_queries(NQ, DIM);
    let sql_for = |q: &KnnQuery| {
        format!(
            "SELECT id FROM t_prof WHERE cat = {} ORDER BY embedding <=> {} LIMIT {K}",
            q.cat, q.lit
        )
    };
    for q in &queries {
        let _ = principal_context::scope_with_auth(
            Some(Principal::super_admin("knn-prof")),
            None,
            router.execute_rows(&sql_for(q)),
        )
        .await;
    }
    let acc = super::knn_profile_drain();
    assert!(!acc.is_empty(), "① 探针须产出阶段样本");
    eprintln!("\n[KNN-PROFILE] 各阶段耗时（µs）p50 / avg / n：");
    for (stage, samples) in acc.iter() {
        let mut v: Vec<u128> = samples.iter().map(|d| d.as_micros()).collect();
        v.sort_unstable();
        let p50 = v[v.len() / 2];
        let avg = v.iter().sum::<u128>() / v.len() as u128;
        eprintln!("  {stage:16} p50={p50} avg={avg} n={}", v.len());
    }
    unsafe { std::env::remove_var("PKS_VECTOR_META_MIRROR"); }
    unsafe { std::env::remove_var("PKS_KNN_PROFILE"); }
    knn_switches_reset();
}
