//! 56-🔴-1 漂移空表快速复现器（BATCH-56）。
//!
//! 背景：`random/select/slt_good_26.test` 单文件跑批，随机位置的平凡单表
//! SELECT 突然返回 0 行（本应 3 行），失败位置逐次漂移、会自愈——非确定性
//! 竞态嫌疑。本测试把 83k 行 SLT 压成最小形态：3 表 × 3 行 + 海量纯 SELECT
//! 循环（与 SLT runner 同一条 router 路径），复现速率提升两个量级，丢行
//! 即打印现场计数并继续统计漂移率。
//!
//! 跑法（sql-full feature 门控，与 slt_corpus_runner 同款）：
//! `cargo test --test drift_empty_scan_repro --features sql-full -- --nocapture --test-threads=1`
//! 迭代量：`DRIFT_ITERS`（默认 200000）。

use pks_db::auth::{scope_principal, Principal};
use pks_db::datafusion::router::RouterError;
use pks_db::datafusion::{PksSqlRouter, RouteResult};
use pks_db::PksDb;

struct ReproDb {
    router: PksSqlRouter,
}

impl ReproDb {
    fn new() -> Self {
        let db = std::sync::Arc::new(PksDb::open_memory().expect("open in-memory db"));
        Self {
            router: PksSqlRouter::new(db),
        }
    }

    /// 与 slt_corpus_runner 同款：RBAC fail-closed 后全语句以 super_admin 执行
    async fn exec(&mut self, sql: &str) -> Result<RouteResult, RouterError> {
        scope_principal(Some(Principal::super_admin("drift-repro")), async {
            self.router.execute(sql).await
        })
        .await
    }

    /// 行数口径统一：DSQP=resp.data 行数；DF=batch 总行数；
    /// Multi（CALL 多结果集，本探针不产出）取首集防御。
    /// 返回 (行数, 路由路径标签)——漂移现场需要知道走的哪条路。
    async fn exec_row_count(&mut self, sql: &str) -> (usize, &'static str) {
        match self.exec(sql).await.expect("查询失败") {
            RouteResult::Dsqp(resp) => (resp.data.len(), "Dsqp"),
            RouteResult::DataFusion(b) => (
                b.iter().map(|batch| batch.num_rows()).sum::<usize>(),
                "DataFusion",
            ),
            RouteResult::DataFusionCacheHit(b) => (
                b.iter().map(|batch| batch.num_rows()).sum::<usize>(),
                "CacheHit",
            ),
            RouteResult::Multi(sets) => match sets.first() {
                Some(RouteResult::Dsqp(resp)) => (resp.data.len(), "Multi/Dsqp"),
                Some(RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b)) => (
                    b.iter().map(|batch| batch.num_rows()).sum::<usize>(),
                    "Multi/DF",
                ),
                _ => (0, "Multi/empty"),
            },
        }
    }
}

#[tokio::test]
async fn drift_empty_scan_repro() {
    let mut db = ReproDb::new();

    // 复刻 slt_good_26 头部：DDL + 每表 3 行（数据此后永不变化）
    let setup = [
        "CREATE TABLE tab0(col0 INTEGER, col1 INTEGER, col2 INTEGER)",
        "CREATE TABLE tab1(col0 INTEGER, col1 INTEGER, col2 INTEGER)",
        "CREATE TABLE tab2(col0 INTEGER, col2 INTEGER, col1 INTEGER)",
        "INSERT INTO tab0 VALUES(89,91,82)",
        "INSERT INTO tab0 VALUES(35,97,1)",
        "INSERT INTO tab0 VALUES(24,86,33)",
        "INSERT INTO tab1 VALUES(64,10,57)",
        "INSERT INTO tab1 VALUES(3,26,54)",
        "INSERT INTO tab1 VALUES(80,13,96)",
        "INSERT INTO tab2 VALUES(7,31,27)",
        "INSERT INTO tab2 VALUES(79,17,38)",
        "INSERT INTO tab2 VALUES(78,59,26)",
    ];
    for sql in setup {
        match db.exec(sql).await {
            Ok(RouteResult::Dsqp(resp)) if resp.status == "error" => {
                panic!("setup 失败 [{sql}]: {}", resp.error.unwrap_or_default())
            }
            Ok(_) => {}
            Err(e) => panic!("setup 失败 [{sql}]: {e}"),
        }
    }

    // 基线确认：三表各 3 行
    for t in ["tab0", "tab1", "tab2"] {
        let (n, path) = db.exec_row_count(&format!("SELECT COUNT(*) FROM {t}")).await;
        assert_eq!(n, 1, "{t} count 应单行，得 {n}");
        let (full, _) = db.exec_row_count(&format!("SELECT col0 FROM {t}")).await;
        assert_eq!(full, 3, "{t} 基线应为 3 行，得 {full}");
        let _ = path;
    }
    eprintln!("[repro] 基线 OK：三表各 3 行，开始漂移循环");

    let iters: usize = std::env::var("DRIFT_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200_000);
    // 轮换查询形态：①同表达式 DISTINCT/非 DISTINCT 对照（窄化 DISTINCT 是否必要条件）
    // ②同表最朴素 SELECT *（任何投影/谓词都去掉）③COUNT ④跨表探针
    let probes = [
        "SELECT DISTINCT - col2 + + col1 * + col2 FROM tab1",
        "SELECT - col2 + + col1 * + col2 FROM tab1",
        "SELECT * FROM tab1",
        "SELECT COUNT(*) FROM tab2",
        "SELECT * FROM tab0 WHERE - col0 NOT IN ( - col0 * - col1 + col0 )",
    ];
    let mut misses = 0usize;
    let mut miss_iter_first = 0usize;
    for i in 0..iters {
        let sql = probes[i % probes.len()];
        let (rows, path) = db.exec_row_count(sql).await;
        // 期望行数：count 类 1 行；其余 3 行
        let expect = if sql.contains("COUNT") { 1 } else { 3 };
        if rows != expect {
            misses += 1;
            if misses == 1 {
                miss_iter_first = i;
            }
            eprintln!(
                "[repro] 🔴 MISS #{misses} @iter {i} via {path}: `{sql}` → {rows} 行（期望 {expect}）"
            );
            if misses >= 20 {
                eprintln!("[repro] 已采 20 个现场，停止");
                break;
            }
        }
        if i % 50_000 == 0 && i > 0 {
            eprintln!("[repro] 进度 {i}/{iters}，miss={misses}");
        }
    }
    eprintln!(
        "[repro] 完成：{iters} 迭代 / miss {misses}（漂移率 {:.2}e-4，首个现场 iter {miss_iter_first}）",
        misses as f64 / iters as f64 * 100.0
    );
    // 复现器本身就是断言：漂移即红（修复后此测试必须稳定绿）
    assert_eq!(misses, 0, "56-🔴-1 漂移未修：{misses} 次空表现场");
}
