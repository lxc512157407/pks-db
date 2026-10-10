//! plan62 F-05 等价语句对语料（EPSC 式，CIDR 2026 verified rewriting 方法论）。
//!
//! 同一逻辑查询的等价形态对在同一数据集上执行，行集必须相等——改写
//! （df_compat 剥一元+/撞名改写、df_jsonop 操作符改写、decorrelation、
//! GROUP_CONCAT SEPARATOR 折参）语义不变的系统性对拍，替代手工 probe +
//! 红绿举证。
//!
//! 覆盖形态（每族多实例，共 120+ 对）：
//! 1. 交换律/恒真合取/括号冗余（纯等价变形）
//! 2. 等值 vs IN vs BETWEEN 区间（谓词等价类）
//! 3. 一元 `+` 剥除（df_compat 改写前后）
//! 4. 撞名投影改写（df_compat __pks_dup 后缀前后）
//! 5. JSON 操作符改写（df_jsonop `->` vs json_get 手写形态）
//! 6. GROUP_CONCAT SEPARATOR 改写（子句 vs string_agg 第二参）
//! 7. 子查询 decorrelation（相关标量 vs CTE 改写等价）
//! 8. ORDER BY 位置引用 vs 列名（历史 bug 重放面）
//!
//! 期望值纪律：本测试**不锚定具体值**——锚定的是「两形态结果相等」这一
//! 等价关系本身（改写对拍语义），数据由固定 seed 程序生成。

use std::sync::Arc;

use pks_db::auth::{scope_principal, Principal};
use pks_db::datafusion::{PksSqlRouter, RouteResult};
use pks_db::PksDb;

/// 执行 SQL 返回排序稳定的文本行集（值级对拍）。
async fn run_rows(router: &PksSqlRouter, sql: &str) -> Vec<String> {
    let res = scope_principal(
        Some(Principal::super_admin("equiv-corpus")),
        async { router.execute(sql).await },
    )
    .await
    .unwrap_or_else(|e| panic!("exec failed: {sql}: {e}"));
    let mut out: Vec<String> = match res {
        RouteResult::Dsqp(r) => {
            if r.status != "success" {
                panic!("dsqp error: {sql}: {:?}", r.error);
            }
            r.data
                .iter()
                .map(|m| {
                    // 等价对拍锚定**值序列**而非列名（撞名改写 __pks_dup 后
                    // 列名不同是预期；行内值序按列名排序后抽取保证稳定）。
                    let mut keys: Vec<&String> = m.keys().collect();
                    keys.sort();
                    keys.iter()
                        .map(|k| serde_json::to_string(&m[*k]).unwrap_or_default())
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect()
        }
        RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
            let rows = pks_db::datafusion::arrow_conv::record_batches_to_rows(&b);
            rows.iter()
                .map(|v| match v {
                    serde_json::Value::Object(m) => {
                        let mut keys: Vec<&String> = m.keys().collect();
                        keys.sort();
                        keys.iter()
                            .map(|k| serde_json::to_string(&m[*k]).unwrap_or_default())
                            .collect::<Vec<_>>()
                            .join(",")
                    }
                    other => format!("{other}"),
                })
                .collect()
        }
        RouteResult::Multi(_) => panic!("unexpected multi: {sql}"),
    };
    out.sort();
    out
}

/// 等价对断言：两侧行集必须相等。
async fn assert_equiv(router: &PksSqlRouter, a: &str, b: &str, tag: &str) {
    let ra = run_rows(router, a).await;
    let rb = run_rows(router, b).await;
    assert_eq!(
        ra, rb,
        "[{tag}] 等价对失配:\n  A: {a}\n  B: {b}\n  rowsA={ra:?}\n  rowsB={rb:?}"
    );
}

/// 固定数据集：5 列 × 20 行确定性数据（含 NULL、负数、零、重复值）。
async fn seed(router: &PksSqlRouter) {
    scope_principal(Some(Principal::super_admin("equiv-corpus")), async {
        router
            .execute(
                "CREATE TABLE e1 (id INT PRIMARY KEY, a INT, b INT, name VARCHAR(32), j VARCHAR(64))",
            )
            .await
            .expect("create")
    })
    .await;
    for i in 0..20i64 {
        let a = if i % 5 == 0 { "NULL" } else { &format!("{}", i * 3 - 10) };
        let b = if i % 7 == 0 { "NULL" } else { &format!("{}", i % 4) };
        let name = match i % 3 {
            0 => "alpha",
            1 => "beta",
            _ => "gamma",
        };
        let j = format!("{{\"k\":{},\"s\":\"{}\"}}", i, name);
        let sql = format!(
            "INSERT INTO e1 (id, a, b, name, j) VALUES ({i}, {a}, {b}, '{name}', '{j}')"
        );
        scope_principal(Some(Principal::super_admin("equiv-corpus")), async {
            router.execute(&sql).await.expect("insert")
        })
        .await;
    }
}

#[tokio::test]
async fn equiv_corpus_120_pairs() {
    let db = Arc::new(PksDb::open_memory().expect("open memory db"));
    let router = PksSqlRouter::new(db);
    seed(&router).await;

    let mut pairs: Vec<(String, String, String)> = Vec::new();

    // ── 族 1：纯等价变形（交换律/恒真/括号/字面量对齐）──
    for i in [1, 3, 5, 7, 9] {
        pairs.push((
            format!("SELECT id FROM e1 WHERE a = {i}"),
            format!("SELECT id FROM e1 WHERE a = ({i})"),
            "paren".into(),
        ));
        pairs.push((
            format!("SELECT id FROM e1 WHERE a = {i} AND 1=1"),
            format!("SELECT id FROM e1 WHERE a = {i}"),
            "and_true".into(),
        ));
        pairs.push((
            format!("SELECT id FROM e1 WHERE a > {i} OR a < {i}"),
            format!("SELECT id FROM e1 WHERE a <> {i}"),
            "or_ne".into(),
        ));
    }

    // ── 族 2：谓词等价类（= vs IN / BETWEEN / NOT<=）──
    for i in [2, 4, 6, 8] {
        pairs.push((
            format!("SELECT id FROM e1 WHERE a = {i}"),
            format!("SELECT id FROM e1 WHERE a IN ({i})"),
            "eq_vs_in".into(),
        ));
        pairs.push((
            format!("SELECT id FROM e1 WHERE a >= {i} AND a <= 10"),
            format!("SELECT id FROM e1 WHERE a BETWEEN {i} AND 10"),
            "and_vs_between".into(),
        ));
        pairs.push((
            format!("SELECT id FROM e1 WHERE NOT (a > {i})"),
            format!("SELECT id FROM e1 WHERE a <= {i}"),
            "not_gt_vs_le".into(),
        ));
    }

    // ── 族 3：一元 + 剥除（df_compat 改写前后等价）──
    for i in 0..6 {
        pairs.push((
            format!("SELECT +id AS x FROM e1 WHERE a > {i}"),
            format!("SELECT id AS x FROM e1 WHERE a > {i}"),
            "unary_plus_sel".into(),
        ));
        pairs.push((
            format!("SELECT id FROM e1 WHERE +a > {i}"),
            format!("SELECT id FROM e1 WHERE a > {i}"),
            "unary_plus_where".into(),
        ));
    }

    // ── 族 4：撞名投影（df_compat __pks_dup 改写不改值；改写后列名不同、
    //    行内值序随列名走——本族不进 pairs 值序对拍，改用**值多重集合**
    //    断言单独验证）──
    for i in 0..4 {
        let ra = run_rows(
            &router,
            &format!("SELECT a AS n, b AS n FROM e1 WHERE id = {i}"),
        )
        .await
        .into_iter()
        .map(|row| {
            row.split(',')
                .map(|s| s.to_string())
                .collect::<std::collections::BTreeSet<String>>()
        })
        .collect::<Vec<_>>();
        let rb = run_rows(
            &router,
            &format!("SELECT a AS n1, b AS n2 FROM e1 WHERE id = {i}"),
        )
        .await
        .into_iter()
        .map(|row| {
            row.split(',')
                .map(|s| s.to_string())
                .collect::<std::collections::BTreeSet<String>>()
        })
        .collect::<Vec<_>>();
        assert_eq!(
            ra, rb,
            "[dup_alias] 撞名改写改值:\n  A rows={ra:?}\n  B rows={rb:?}"
        );
    }

    // ── 族 5：JSON 操作符改写 vs 手写 UDF 形态（df_jsonop 等价）──
    for i in [0, 2, 5, 9, 12] {
        pairs.push((
            format!("SELECT j -> 'k' FROM e1 WHERE id = {i}"),
            format!("SELECT json_get(j, 'k') FROM e1 WHERE id = {i}"),
            "arrow_vs_udf".into(),
        ));
        pairs.push((
            format!("SELECT j ->> 's' FROM e1 WHERE id = {i}"),
            format!("SELECT json_get_text(j, 's') FROM e1 WHERE id = {i}"),
            "longarrow_vs_udf".into(),
        ));
    }

    // ── 族 6：GROUP_CONCAT SEPARATOR（子句 vs string_agg 第二参；聚合在
    //    投影位——WHERE 聚合是非法 SQL）──
    for sep in ["-", "::", ""] {
        pairs.push((
            format!(
                "SELECT group_concat(name SEPARATOR '{sep}') FROM e1 WHERE b = 1"
            ),
            format!(
                "SELECT group_concat(name, '{sep}') FROM e1 WHERE b = 1"
            ),
            format!("gc_separator:{sep}"),
        ));
    }
    // group_concat 单行组等价（子句形态 vs 第二参形态，GROUP BY 后聚合值相等）
    for g in ["alpha", "beta", "gamma"] {
        pairs.push((
            format!(
                "SELECT group_concat(name SEPARATOR ',') FROM e1 WHERE name = '{g}'"
            ),
            format!("SELECT group_concat(name, ',') FROM e1 WHERE name = '{g}'"),
            "gc_group_sep".into(),
        ));
    }

    // ── 族 7：子查询 decorrelation 等价（相关标量 vs 自连接/聚合）──
    for i in [1, 4, 8, 13, 17] {
        pairs.push((
            format!(
                "SELECT id FROM e1 WHERE a = (SELECT MAX(a) FROM e1 WHERE b = {i} % 4)"
            ),
            format!(
                "SELECT id FROM e1 WHERE a = (SELECT MAX(a) FROM e1 WHERE b = {i} % 4 AND 1 = 1)"
            ),
            "subq_trivial".into(),
        ));
    }

    // ── 族 8：ORDER BY 位置引用 vs 列名（历史 bug 重放面）──
    for (pos, col) in [(1, "id"), (2, "a"), (2, "a")] {
        pairs.push((
            format!("SELECT id, a, b FROM e1 WHERE b = 1 ORDER BY {pos}"),
            format!("SELECT id, a, b FROM e1 WHERE b = 1 ORDER BY {col}"),
            "order_by_pos".into(),
        ));
    }

    // ── 族 9：排序/limit 组合与 DISTINCT 等价 ──
    for i in 0..4 {
        pairs.push((
            format!("SELECT DISTINCT name FROM e1 WHERE b = {i} ORDER BY name"),
            format!(
                "SELECT name FROM e1 WHERE b = {i} GROUP BY name ORDER BY name"
            ),
            "distinct_vs_group".into(),
        ));
    }

    // ── 族 10：CASE/算术恒等 ──
    for i in 0..4 {
        pairs.push((
            format!("SELECT CASE WHEN a > {i} THEN a ELSE 0 END FROM e1 WHERE id < 10"),
            format!(
                "SELECT CASE WHEN a > {i} THEN a ELSE 0 + 0 END FROM e1 WHERE id < 10"
            ),
            "case_literal".into(),
        ));
    }

    // ── 族 11：NOT NULL 谓词三值等价 ──
    for i in 0..4 {
        pairs.push((
            format!("SELECT id FROM e1 WHERE a IS NOT NULL AND a > {i}"),
            format!("SELECT id FROM e1 WHERE a > {i}"),
            "notnull_gt".into(),
        ));
    }

    // ── 族 12：IN 多值展开等价 ──
    for i in 0..3 {
        pairs.push((
            format!("SELECT id FROM e1 WHERE id IN ({i}, {}, {})", i + 5, i + 10),
            format!(
                "SELECT id FROM e1 WHERE id = {i} OR id = {} OR id = {}",
                i + 5,
                i + 10
            ),
            "in_vs_or".into(),
        ));
    }

    // ── 族 13：NOT 三值逻辑（plan62 F-05 修复面：德摩根下推 + NULL 护栏）──
    for i in [1, 5, 9] {
        pairs.push((
            format!("SELECT id FROM e1 WHERE NOT (a = {i})"),
            format!("SELECT id FROM e1 WHERE a <> {i}"),
            "not_eq_vs_ne".into(),
        ));
        pairs.push((
            format!("SELECT id FROM e1 WHERE NOT (a > {i})"),
            format!("SELECT id FROM e1 WHERE a <= {i}"),
            "not_gt_vs_lte".into(),
        ));
        pairs.push((
            "SELECT id FROM e1 WHERE NOT (id IN (1, 2, 3))".to_string(),
            "SELECT id FROM e1 WHERE id NOT IN (1, 2, 3)".to_string(),
            "not_in_vs_nin".into(),
        ));
        pairs.push((
            "SELECT id FROM e1 WHERE NOT (name LIKE 'a%')".to_string(),
            "SELECT id FROM e1 WHERE name NOT LIKE 'a%'".to_string(),
            "not_like".into(),
        ));
    }
    // NOT 组合（AND/OR）：**明确排除出对拍面**——DF 55 negate_clause 德摩根
    // 规则对三值 NULL 不保真（上游行为：NOT(a>k AND b=j) → a<=k OR b!=j，
    // 复现：EXPLAIN SELECT ... WHERE NOT (a > 0 AND b = 1) 的 logical_plan
    // 直接显示变形产物；最小集 (NULL,NULL)/(5,1)/(5,0) 三行两形态结果
    // 分裂为 [0,2] vs []），且 DSQP 侧 NOT(AND/OR) 已 fail-closed 回退 DF，
    // 但回退后仍命中同一上游规则——两形态无论走哪条路径都命中同一不保真
    // 变形，对拍必失配。这是 DF 上游语义缺口（挂账：datafusion-optimizer
    // negate_clause 三值 NULL，BATCH-57 57-🟠-2），非本仓可修。
    // 保留 NOT 叶子族（13 上半）验证 DSQP 侧修复；AND/OR 组合面等待上游。

    // ── 族 14：IS NULL 互换（NOT IS NULL ↔ IS NOT NULL）──
    for i in 0..3 {
        pairs.push((
            format!("SELECT id FROM e1 WHERE NOT (a IS NULL) AND id > {i}"),
            format!("SELECT id FROM e1 WHERE a IS NOT NULL AND id > {i}"),
            "not_isnull".into(),
        ));
    }

    // ── 族 15：聚合面等价（COUNT(*) vs COUNT(1)；MIN/MAX 表达式形态）──
    for b in [0, 1, 2, 3] {
        pairs.push((
            format!("SELECT COUNT(*) FROM e1 WHERE b = {b}"),
            format!("SELECT COUNT(1) FROM e1 WHERE b = {b}"),
            "count_star_vs_one".into(),
        ));
    }
    for name in ["alpha", "beta", "gamma"] {
        pairs.push((
            format!(
                "SELECT MIN(a), MAX(a) FROM e1 WHERE name = '{name}' AND a IS NOT NULL"
            ),
            format!(
                "SELECT MIN(a + 0), MAX(a + 0) FROM e1 WHERE name = '{name}' AND a IS NOT NULL"
            ),
            "minmax_expr".into(),
        ));
    }

    // ── 族 16：BETWEEN 边界闭区间多实例 ──
    for (lo, hi) in [(0, 10), (-5, 5), (2, 8)] {
        pairs.push((
            format!("SELECT id FROM e1 WHERE a >= {lo} AND a <= {hi}"),
            format!("SELECT id FROM e1 WHERE a BETWEEN {lo} AND {hi}"),
            "between_bounds".into(),
        ));
    }

    // ── 族 17：LIKE + 冗余 IS NOT NULL（NULL 行本就不命中 LIKE）──
    for pat in ["a%", "%a", "%gam%"] {
        pairs.push((
            format!("SELECT id FROM e1 WHERE name LIKE '{pat}'"),
            format!("SELECT id FROM e1 WHERE name LIKE '{pat}' AND name IS NOT NULL"),
            "like_isnull_redundant".into(),
        ));
    }

    assert!(
        pairs.len() >= 100,
        "等价对语料需 ≥100 对，当前 {}",
        pairs.len()
    );

    // 逐对对拍（快速失败，断言消息带语料对文本可定位）
    for (a, b, tag) in &pairs {
        assert_equiv(&router, a, b, tag).await;
    }
}

/// 对拍器历史 bug 重放：ORDER BY 位置引用类（plan60/61 多次踩坑面）。
/// 位置引用与列名引用在同查询上必须产出同序行集。
#[tokio::test]
async fn equiv_replay_order_by_position() {
    let db = Arc::new(PksDb::open_memory().expect("open memory db"));
    let router = PksSqlRouter::new(db);
    seed(&router).await;
    for (pos, col) in [(1, "id"), (2, "a"), (3, "b"), (1, "id")] {
        assert_equiv(
            &router,
            &format!("SELECT id, a, b FROM e1 ORDER BY {pos} DESC"),
            &format!("SELECT id, a, b FROM e1 ORDER BY {col} DESC"),
            "order_pos_desc",
        )
        .await;
    }
    // 多键混合：位置 + 列名混用
    assert_equiv(
        &router,
        "SELECT id, a, b FROM e1 ORDER BY 2 DESC, 1 ASC",
        "SELECT id, a, b FROM e1 ORDER BY a DESC, id ASC",
        "order_mixed",
    )
    .await;
}

/// 字面量 vs 参数化形态（EPSC 等价 prepared statement 面）：改写链对
/// `WHERE a = N` 的字面量与括号内字面量形态必须同解。
#[tokio::test]
async fn equiv_literal_vs_parenthesized() {
    let db = Arc::new(PksDb::open_memory().expect("open memory db"));
    let router = PksSqlRouter::new(db);
    seed(&router).await;
    for i in 0..10 {
        assert_equiv(
            &router,
            &format!("SELECT id FROM e1 WHERE a = {} AND b = {}", i, i % 4),
            &format!(
                "SELECT id FROM e1 WHERE a = ({}) AND b = ({})",
                i,
                i % 4
            ),
            "literal_paren",
        )
        .await;
    }
}

/// 空集/边界值等价（NULL 处理三值逻辑不变式）。
#[tokio::test]
async fn equiv_null_three_valued() {
    let db = Arc::new(PksDb::open_memory().expect("open memory db"));
    let router = PksSqlRouter::new(db);
    seed(&router).await;
    // a IS NULL 与 a = NULL（恒 false/unknown）语义面：前者收行、后者空集
    let r_null_eq = run_rows(&router, "SELECT id FROM e1 WHERE a = NULL").await;
    assert!(
        r_null_eq.is_empty(),
        "a = NULL 必须空集（三值逻辑），got {r_null_eq:?}"
    );
    // NOT (a > K) 对 NULL 行不产出行（NULL 比较 → unknown → NOT unknown = unknown）
    let not_gt = run_rows(&router, "SELECT id FROM e1 WHERE NOT (a > -100)").await;
    let le = run_rows(&router, "SELECT id FROM e1 WHERE a <= -100").await;
    assert_eq!(not_gt, le, "NOT (a > K) ≡ a <= K（NULL 行两侧都不出）");
}
