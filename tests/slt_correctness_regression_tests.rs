// SLT 语料实锤的三项正确性回归（2026-09-04，plan41 S7 挖出）：
// 1. 矛盾区间：col3 = 9 AND col3 <= 7 → 0 行（此前 DSQP 转译同字段多条件静默覆盖只剩单边）
// 2. 顺序污染：首查 col1 > 0.42 后二查 col1 > 24.93 → 5 行（此前 approx 缓存
//    semantic_lookup 余弦 0.986 ≥ 0.85 把不同 filters 当等价，返回全表缓存）
// 3. 多范围：col3 >= 36 AND col3 < 48 → [2]（此前 FilterOp 多算子「取第一个」丢条件）
#![cfg(feature = "sql-full")]

use std::sync::Arc;
use pks_db::PksDb;
use pks_db::datafusion::PksSqlRouter;

async fn run(router: &PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
    let sql_owned = sql.to_string();
    pks_db::auth::scope_principal(
        Some(pks_db::auth::Principal::super_admin("slt-regression")),
        async move { router.execute_rows(&sql_owned).await },
    )
    .await
    .expect(sql)
}

/// col1/col3 与 gregrahn commute/10 的 tab0 同款（10 行，pinned 期望的出处）
async fn setup_tab0(router: &PksSqlRouter) {
    for s in [
        "CREATE TABLE tab0(pk INTEGER PRIMARY KEY, col0 INTEGER, col1 FLOAT, col2 VARCHAR, col3 INTEGER, col4 FLOAT, col5 VARCHAR)",
        "INSERT INTO tab0 VALUES(0,86,94.96,'vuopk',91,47.78,'sikuk')",
        "INSERT INTO tab0 VALUES(1,37,20.85,'zfuqj',30,10.69,'rtcha')",
        "INSERT INTO tab0 VALUES(2,6,47.54,'vubiv',38,46.63,'nnuey')",
        "INSERT INTO tab0 VALUES(3,72,30.63,'rezor',59,11.19,'mdler')",
        "INSERT INTO tab0 VALUES(4,12,29.62,'gvmir',68,69.67,'yfnxa')",
        "INSERT INTO tab0 VALUES(5,64,21.49,'ruygp',31,13.66,'fhwkn')",
        "INSERT INTO tab0 VALUES(6,90,9.37,'tehgk',71,65.72,'uibwi')",
        "INSERT INTO tab0 VALUES(7,38,43.14,'axgch',27,98.95,'oikcl')",
        "INSERT INTO tab0 VALUES(8,3,22.4,'yigev',19,45.65,'tbbkw')",
        "INSERT INTO tab0 VALUES(9,95,14.32,'vssyg',8,12.93,'epgyr')",
    ] {
        run(router, s).await;
    }
}

fn sorted_pks(rows: &[serde_json::Value]) -> Vec<i64> {
    let mut pks: Vec<i64> = rows
        .iter()
        .filter_map(|r| r.get("pk").and_then(|v| v.as_i64()))
        .collect();
    pks.sort_unstable();
    pks
}

/// 回归#1：矛盾区间谓词必须返回 0 行（修前：DSQP 转译 `$eq` 覆盖/被覆盖只剩单边 → 错误返回行）
#[tokio::test]
async fn contradictory_range_returns_zero_rows() {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let router = PksSqlRouter::new(db);
    setup_tab0(&router).await;
    let pks = sorted_pks(&run(&router, "SELECT pk FROM tab0 WHERE col3 = 9 AND col3 <= 7").await);
    assert_eq!(pks, Vec::<i64>::new(), "矛盾谓词 col3=9 AND col3<=7 应返回 0 行");
    // 换向写法同款
    let pks = sorted_pks(&run(&router, "SELECT pk FROM tab0 WHERE col3 <= 7 AND col3 = 9").await);
    assert_eq!(pks, Vec::<i64>::new());
}

/// 回归#2：顺序污染（修前：首查全表命中写入 approx 缓存后，二查不同 filters 被语义近似命中）
#[tokio::test]
async fn sequential_queries_no_cache_pollution() {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let router = PksSqlRouter::new(db);
    setup_tab0(&router).await;

    // 第 1 查：col1 > 0.42 全表命中（10 行，≥10 触发 approx 缓存写入）
    let pks = sorted_pks(&run(&router, "SELECT pk FROM tab0 WHERE col1 > 0.42").await);
    assert_eq!(pks.len(), 10);

    // 第 2 查：col1 > 24.93 只应 5 行——修前被 semantic_lookup 用第 1 查的全表缓存顶替
    let pks = sorted_pks(&run(&router, "SELECT pk FROM tab0 WHERE (col1 > 24.93)").await);
    assert_eq!(pks, vec![0, 2, 3, 4, 7], "顺序污染：谓词被缓存顶替");

    // 第 3 查：换向写法同款
    let pks = sorted_pks(&run(&router, "SELECT pk FROM tab0 WHERE (24.93 < col1)").await);
    assert_eq!(pks, vec![0, 2, 3, 4, 7]);
}

/// 回归#3：同字段多范围条件全生效（修前：`$gte+$lt` 只应用第一个算子）
#[tokio::test]
async fn multi_range_predicate_all_ops_applied() {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let router = PksSqlRouter::new(db);
    setup_tab0(&router).await;

    // col3 ∈ [36,48)：只有 pk=2（col3=38）
    let pks = sorted_pks(&run(&router, "SELECT pk FROM tab0 WHERE (col3 >= 36) AND (col3 < 48)").await);
    assert_eq!(pks, vec![2], "双范围 gte+lt 只应用了单边");

    // col3 > 57 AND col3 >= 86 AND col0 <= 13：无行满足（pk4 的 col3=68 不满足 >=86）
    let pks = sorted_pks(&run(&router, "SELECT pk FROM tab0 WHERE col3 > 57 AND col3 >= 86 AND col0 <= 13").await);
    assert_eq!(pks, Vec::<i64>::new(), "gt+gte 同字段只应用了 gt");
}

/// 回归#4：嵌套括号三算子矛盾范围必须 0 行（修前：`numeric_to_between` 只要含
/// $gte+$lte 就合并 Between(0,90)，多余的 `$gt:99` 被静默丢弃 → 返回 9 行）
#[tokio::test]
async fn triple_range_nested_parens_zero_rows() {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let router = PksSqlRouter::new(db);
    setup_tab0(&router).await;
    let pks = sorted_pks(&run(&router, "SELECT pk FROM tab0 WHERE col0 > 99 AND ( col0 >= 0 AND col0 <= 90)").await);
    assert_eq!(pks, Vec::<i64>::new(), "三算子矛盾范围被静默丢条件");
    // 无括号同款
    let pks = sorted_pks(&run(&router, "SELECT pk FROM tab0 WHERE col0 > 99 AND col0 >= 0 AND col0 <= 90").await);
    assert_eq!(pks, Vec::<i64>::new());
    // 深嵌套可满足形态
    let pks = sorted_pks(&run(&router, "SELECT pk FROM tab0 WHERE (col0 > 34) AND ((( col0 >= 16 AND col0 <= 86)))").await);
    assert_eq!(pks, vec![0, 1, 3, 5, 7]);
}

/// 回归#5：ORDER BY 投影序号形态（`ORDER BY 1 DESC`）排序键不得静默丢弃
/// （修前：extract_column_name 对序号返回空串 → filter_map 丢键 → 返回扫描序）
#[tokio::test]
async fn order_by_ordinal_desc_respected() {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let router = PksSqlRouter::new(db);
    setup_tab0(&router).await;
    // setup_tab0 的 col1>71.33 只有 pk=0（94.96）——单命中不足以验排序，
    // 用更宽的阈值：col1>40 → pk∈{0,2,7}（94.96,47.54,43.14），ORDER BY 1 = pk DESC → [7,2,0]
    let pks = sorted_pks_desc(&run(&router, "SELECT pk FROM tab0 WHERE col1 > 40 ORDER BY 1 DESC").await);
    assert_eq!(pks, vec![7, 2, 0], "序号排序键丢失");
    // 列名形态对照
    let pks = sorted_pks_desc(&run(&router, "SELECT pk FROM tab0 WHERE col1 > 40 ORDER BY pk DESC").await);
    assert_eq!(pks, vec![7, 2, 0]);
}

/// 保留输出序（ORDER BY 语义验证须按原序断言，不能 sort）
fn sorted_pks_desc(rows: &[serde_json::Value]) -> Vec<i64> {
    rows.iter()
        .filter_map(|r| r.get("pk").and_then(|v| v.as_i64()))
        .collect()
}

/// 回归#6：DELETE 带 OR/AND 混合谓词不得升级为全删
/// （修前：filters 全不可下推 → push_filters 空 → truncate 全删，删光 10 行）
#[tokio::test]
async fn delete_mixed_predicate_no_truncate_escalation() {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let router = PksSqlRouter::new(db);
    setup_tab0(&router).await;
    // setup_tab0（commute 数据）下谓词命中 [0,2,3,4,7,8]，删后应恰剩 [1,5,6,9]
    // （修前：全删 → 空表）
    run(&router, "DELETE FROM tab0 WHERE col1 > 22.17 OR (col0 > 6 AND col1 > 29.22) AND col0 <= 78 AND col0 < 65").await;
    let left = sorted_pks(&run(&router, "SELECT pk FROM tab0").await);
    assert_eq!(left, vec![1, 5, 6, 9], "DELETE 混合谓词被升级成全删/删错范围");
}
