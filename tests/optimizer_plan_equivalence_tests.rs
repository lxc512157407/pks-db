//! 优化器计划等价测试（plan41 谱系 #13：查询计划 diff 真空）
//!
//! 与执行级对拍（sql_tlp/diff_engine）的分工：那边验"结果对不对"，这里验
//! "计划稳不稳"——语义等价的 SQL 改写（谓词顺序置换/恒真谓词注入/冗余排序）
//! 应产出**可比较的一致优化计划**。计划抖动 = 优化器非确定性或规则顺序敏感，
//! 是性能回归（plan 缓存失效/指纹误命中）的先导信号（双缓存孪生指纹 bug 先例：
//! 指纹缺 order_by/pagination 导致 DESC 命中 ASC 缓存——计划/指纹敏感性的实害）。
//!
//! 口径：不要求计划逐字节相等（等价改写可合法产生不同 plan），断言两级：
//! 1. **强断言**：恒真谓词 `1=1` 注入后计划应与原计划等价（DataFusion 会消除
//!    恒真 Filter；残留即优化缺口——这是 datafusion null-eliminate-filter PR
//!    配套工作的测试面）
//! 2. **弱断言**：谓词交换律（A AND B vs B AND A）计划归一化后应一致——
//!    优化器对合取顺序不应敏感（normalize：剥行列别名噪声后比对 plan 树形状）
//!
//! 运行：`cargo test --test optimizer_plan_equivalence_tests -- --test-threads=2`

#[path = "sql_tlp_helpers.rs"]
mod sql_tlp_helpers;

use pks_db::auth::{Principal, principal_context::scope_with_auth_sync};
use pks_db::datafusion::PksSessionContext;
use proptest::prelude::*;
use sql_tlp_helpers::*;

/// 取 SQL 的优化后逻辑计划字符串（归一化：压缩空白）。
///
/// 路径：sql_dataframe → DataFrame::into_optimized_plan（DataFrame 无
/// `optimized_logical_plan` 方法，用 into_optimized_plan 消费 df 触发优化器）。
/// 不能用 `df.logical_plan()`——那是 ctx.sql() 返回时的未优化计划，恒真谓词/
/// 书写顺序原样残留，拿它断言会把"优化器没跑"误判成"优化缺口"（首跑实测踩过）。
fn optimized_plan(db: &pks_db::engine::PksDb, sql: &str) -> String {
    let rt = tokio::runtime::Runtime::new().expect("rt");
    scope_with_auth_sync(Some(Principal::super_admin("plan-eq")), None, || {
        let ctx = PksSessionContext::new(db);
        let df = rt.block_on(async { ctx.sql_dataframe(sql).await.expect("plan sql") });
        let plan = df.into_optimized_plan().expect("optimize");
        let rendered = format!("{}", plan.display_graphviz());
        // 归一化：压掉所有空白差异（graphviz 输出含节点 id，等价改写可能重排）
        rendered.split_whitespace().collect::<Vec<_>>().join(" ")
    })
}

/// 同库双查计划一致（基线：同 SQL 必须同计划——缓存路径下 plan 必须可复现）。
#[test]
fn same_sql_same_plan_baseline() {
    let db = open_db_with(&tlp_entity());
    let p1 = optimized_plan(&db, "SELECT id, x FROM tlp_t WHERE x > 0");
    let p2 = optimized_plan(&db, "SELECT id, x FROM tlp_t WHERE x > 0");
    assert_eq!(p1, p2, "同 SQL 两次优化计划必须一致（非确定性优化器=缓存毒性）");
}

/// 恒真谓词注入：`WHERE P` vs `WHERE P AND 1=1` 计划应一致（1=1 被消除）。
#[test]
fn tautology_predicate_eliminated() {
    let db = open_db_with(&tlp_entity());
    let base = optimized_plan(&db, "SELECT id FROM tlp_t WHERE x > 0");
    let with_taut = optimized_plan(&db, "SELECT id FROM tlp_t WHERE x > 0 AND 1 = 1");
    assert_eq!(
        base, with_taut,
        "1=1 恒真谓词应被优化器消除，两计划应一致；不一致=恒真消除缺口"
    );
}

/// 矛盾谓词：`WHERE P AND 1=0` 应被识别为空结果（计划含 EmptyRelation）。
#[test]
fn contradiction_predicate_detected() {
    let db = open_db_with(&tlp_entity());
    let plan = optimized_plan(&db, "SELECT id FROM tlp_t WHERE x > 0 AND 1 = 0");
    assert!(
        plan.contains("EmptyRelation"),
        "矛盾谓词 (1=0) 应短路为 EmptyRelation，实际计划：{plan}"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(80))]
    #[test]
    fn predicate_commutation_plan_equivalence(
        rows in prop::collection::vec(tlp_row(), 1..40),
    ) {
        with_super_admin_result(|| {
            let db = open_db_with(&tlp_entity());
            insert_rows(&db, "tlp_t", &rows);

            // 谓词交换律：A AND B ≡ B AND A——计划归一化后应一致。
            // 已知上游行为（DataFusion 55 实测）：优化器不做合取项排序归一，
            // Filter 与下推 partial_filters 里的谓词保留书写顺序，且谓词片段
            // 黏着在宿主 label 里，字符串级切分无法干净剥离。因此本断言用
            // 双重口径：
            // ①骨架：把两个谓词全文替换为占位符后，整串必须逐字一致
            //   （节点结构/投影下推/Schema 全等）；
            // ②多重集：两谓词各自出现次数必须相等（AB 与 BA 对称）。
            // 若未来上游引入合取排序规则，可收紧回全字符串相等。
            let p1 = "tlp_t.x > Float64(10)";
            let p2 = "tlp_t.x < Float64(999)";
            let ab = optimized_plan(&db, "SELECT id FROM tlp_t WHERE x > 10 AND x < 999");
            let ba = optimized_plan(&db, "SELECT id FROM tlp_t WHERE x < 999 AND x > 10");

            let skeleton = |p: &str| -> String {
                p.replace(p1, "PRED").replace(p2, "PRED")
            };
            prop_assert_eq!(skeleton(&ab), skeleton(&ba),
                "谓词交换后计划骨架不一致（节点结构/下推差异=真抖动）：AB={} BA={}", ab, ba);

            let count = |p: &str, pat: &str| -> usize { p.matches(pat).count() };
            prop_assert_eq!(count(&ab, p1), count(&ba, p1), "谓词 P1 出现次数不对称");
            prop_assert_eq!(count(&ab, p2), count(&ba, p2), "谓词 P2 出现次数不对称");
            Ok(())
        })?;
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(60))]
    #[test]
    fn redundant_inner_query_noop(
        rows in prop::collection::vec(tlp_row(), 1..30),
    ) {
        with_super_admin_result(|| {
            let db = open_db_with(&tlp_entity());
            insert_rows(&db, "tlp_t", &rows);

            // 无操作子查询折叠：SELECT * FROM (SELECT * FROM t) ≡ SELECT * FROM t
            let direct = optimized_plan(&db, "SELECT id, x, y FROM tlp_t");
            let wrapped = optimized_plan(&db, "SELECT id, x, y FROM (SELECT id, x, y FROM tlp_t)");
            prop_assert_eq!(direct, wrapped, "冗余子查询应被折叠，计划应与直查一致");
            Ok(())
        })?;
    }
}
