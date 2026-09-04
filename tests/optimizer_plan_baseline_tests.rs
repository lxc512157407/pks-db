//! 优化器计划基线测试（plan41 谱系 #13：计划 diff 基线库）
//!
//! 目标：防止优化器非确定性或规则顺序变化导致计划漂移。
//! 使用 tlp_entity (id, x, y) 可表达的计划模式子集，
//! 每次测试对比当前计划 vs 基线，偏差>阈值告警。
//! PLAN_REBASELINE=1 时重新生成基线（CI 维护用）。
//!
//! 复用 optimizer_plan_equivalence_tests.rs 的 optimized_plan() 归一化口径。
//! 运行：
//!   cargo test --test optimizer_plan_baseline_tests --features sql-full -- --test-threads=2
//!   PLAN_REBASELINE=1 cargo test --test optimizer_plan_baseline_tests --features sql-full -- --test-threads=2

#[path = "sql_tlp_helpers.rs"]
mod sql_tlp_helpers;

use sql_tlp_helpers::*;
use std::path::PathBuf;
use std::fs;

/// 计划快照目录（相对于仓库根）。
const BASELINE_DIR: &str = "tests/plan_baselines";

/// 测试查询子集（覆盖不同计划形态：单表扫描/聚合/排序/子查询/多表 JOIN）。
const BASELINE_QUERIES: &[(&str, &str)] = &[
    // Q1: 聚合 + 排序 + LIMIT
    ("q1_agg_sort_limit", "SELECT x, SUM(x) AS sx FROM tlp_t WHERE x > 0 GROUP BY x ORDER BY sx DESC LIMIT 10"),
    // Q2: 多重聚合
    ("q2_multi_agg", "SELECT COUNT(*), AVG(x), SUM(x), MIN(x), MAX(x) FROM tlp_t"),
    // Q3: WHERE 子查询（相关子查询）
    ("q3_subquery", "SELECT id FROM tlp_t t1 WHERE x > (SELECT AVG(x) FROM tlp_t t2 WHERE t2.y = t1.y)"),
    // Q4: 多表 JOIN
    ("q4_join", "SELECT t1.id, t2.id FROM tlp_t t1 JOIN tlp_t t2 ON t1.id = t2.id"),
    // Q5: DISTINCT
    ("q5_distinct", "SELECT DISTINCT y FROM tlp_t WHERE x IS NOT NULL"),
    // Q6: CASE WHEN 表达式
    ("q6_case", "SELECT id, CASE WHEN x > 0 THEN 'positive' WHEN x < 0 THEN 'negative' ELSE 'zero' END AS sign FROM tlp_t"),
    // Q7: UNION
    ("q7_union", "SELECT id FROM tlp_t WHERE x > 0 UNION SELECT id FROM tlp_t WHERE x < 0"),
    // Q8: IN 子查询
    ("q8_in_subquery", "SELECT id FROM tlp_t WHERE y IN (SELECT DISTINCT y FROM tlp_t WHERE x > 0)"),
];

/// 取计划快照文件路径。
fn baseline_path(name: &str) -> PathBuf {
    PathBuf::from(BASELINE_DIR).join(format!("{}.plan", name))
}

/// 取当前优化计划（复用 optimizer_plan_equivalence_tests 的归一化口径）。
fn current_plan(db: &pks_db::engine::PksDb, sql: &str) -> String {
    use pks_db::auth::{Principal, principal_context::scope_with_auth_sync};
    use pks_db::datafusion::PksSessionContext;

    let rt = tokio::runtime::Runtime::new().expect("rt");
    scope_with_auth_sync(Some(Principal::super_admin("plan-baseline")), None, || {
        let ctx = PksSessionContext::new(db);
        let df = rt.block_on(async { ctx.sql_dataframe(sql).await.expect("plan sql") });
        let plan = df.into_optimized_plan().expect("optimize");
        let rendered = format!("{}", plan.display_graphviz());
        rendered.split_whitespace().collect::<Vec<_>>().join(" ")
    })
}

/// 加载基线计划（不存在时返回空，测试会跳过）。
fn load_baseline(name: &str) -> Option<String> {
    let path = baseline_path(name);
    if path.exists() {
        fs::read_to_string(&path).ok()
    } else {
        None
    }
}

/// 保存当前计划为新基线。
fn save_baseline(name: &str, plan: &str) -> std::io::Result<()> {
    let dir = PathBuf::from(BASELINE_DIR);
    fs::create_dir_all(&dir)?;
    fs::write(baseline_path(name), plan)
}

/// 通用计划基线测试。
fn test_plan_baseline(name: &str, sql: &str) {
    let db = open_db_with(&tlp_entity());
    let current = current_plan(&db, sql);

    // PLAN_REBASELINE=1 时写新基线并跳过断言（CI 维护用）。
    if std::env::var("PLAN_REBASELINE").is_ok() {
        save_baseline(name, &current).expect("save baseline");
        println!("[PLAN_REBASELINE] {} baseline updated", name);
        return;
    }

    // 正常模式：对比基线。
    match load_baseline(name) {
        Some(baseline) => {
            if current != baseline {
                // 打印差异（简化：仅打印前 200 字符供人工核对）。
                eprintln!("[PLAN_DRIFT] {}: baseline vs current differ", name);
                eprintln!("  baseline (first 200): {}", &baseline[..baseline.len().min(200)]);
                eprintln!("  current  (first 200): {}", &current[..current.len().min(200)]);
                assert_eq!(current, baseline, "计划漂移: {} vs baseline", name);
            }
        }
        None => {
            // 无基线时跳过（首次运行或 CI 清理后）。
            println!("[SKIP] {}: no baseline, run with PLAN_REBASELINE=1 to create", name);
        }
    }
}

// ── 各查询的基线测试 ────────────────────────────────────────────────

macro_rules! baseline_tests {
    ($($name:ident => $sql:expr),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                test_plan_baseline(stringify!($name), $sql);
            }
        )*
    };
}

baseline_tests! {
    q1_agg_sort_limit => "SELECT x, SUM(x) AS sx FROM tlp_t WHERE x > 0 GROUP BY x ORDER BY sx DESC LIMIT 10",
    q2_multi_agg => "SELECT COUNT(*), AVG(x), SUM(x), MIN(x), MAX(x) FROM tlp_t",
    q3_subquery => "SELECT id FROM tlp_t t1 WHERE x > (SELECT AVG(x) FROM tlp_t t2 WHERE t2.y = t1.y)",
    q4_join => "SELECT t1.id, t2.id FROM tlp_t t1 JOIN tlp_t t2 ON t1.id = t2.id",
    q5_distinct => "SELECT DISTINCT y FROM tlp_t WHERE x IS NOT NULL",
    q6_case => "SELECT id, CASE WHEN x > 0 THEN 'positive' WHEN x < 0 THEN 'negative' ELSE 'zero' END AS sign FROM tlp_t",
    q7_union => "SELECT id FROM tlp_t WHERE x > 0 UNION SELECT id FROM tlp_t WHERE x < 0",
    q8_in_subquery => "SELECT id FROM tlp_t WHERE y IN (SELECT DISTINCT y FROM tlp_t WHERE x > 0)",
}
