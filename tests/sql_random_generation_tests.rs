//! 随机 SQL 生成 + 双预言（plan41 差距#7：sqlsmith 类常驻生成器）
//!
//! 与 TLP 的区别：TLP 用固定查询形态验证蜕变关系；本文件**随机生成查询**，
//! 每条跑两个预言：
//! 1. **重执行确定性**：同一条 SQL 跑两遍结果必须全等（缓存/指纹/并行执行
//!    任一环节的 nondeterminism 都会暴露——双缓存孪生指纹 bug 先例）
//! 2. **TLP 蜕变**：随机谓词 P 下 Q vs Q∧P ∪ Q∧¬P ∪ Q∧P IS NULL 行数守恒
//!
//! 复用 sql_tlp_helpers（表构造/插入/排序矩阵/diff），生成器只做 SELECT，
//! 语法空间刻意收窄到引擎稳定方言（避免把 proptest case 花在解析器报错上）。
//!
//! 运行：`cargo test --test sql_random_generation_tests -- --test-threads=2`

#[path = "sql_tlp_helpers.rs"]
mod sql_tlp_helpers;

use proptest::prelude::*;
use sql_tlp_helpers::*;

// ── 生成器 ───────────────────────────────────────────────────────────

/// 随机谓词（列 x 上）：比较运算 × 字面量，返回 (SQL 谓词, 可生成 NULL 的列名)。
/// 只对 x 列做 TLP——它是唯一的可 NULL 数值列，三分支语义闭合。
fn predicate_strategy() -> impl Strategy<Value = String> {
    let cmp = prop_oneof![
        Just(" > "),
        Just(" < "),
        Just(" >= "),
        Just(" <= "),
        Just(" = "),
        Just(" <> "),
    ];
    let lit = -500.0f64..500.0;
    (cmp, lit).prop_map(|(op, l)| format!("x{op}{l:.3}"))
}

/// 随机投影：固定列序（id,x,y）的子集，非空。
fn projection_strategy() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![Just("id"), Just("x"), Just("y")],
        1..=3,
    )
    .prop_map(|mut cols| {
        // 去重保序
        let mut seen: Vec<&str> = Vec::new();
        cols.retain(|c| {
            if seen.contains(&&**c) {
                false
            } else {
                seen.push(c);
                true
            }
        });
        cols.join(", ")
    })
}

/// 完整随机 SELECT（单表 tlp_t）。
fn random_select() -> impl Strategy<Value = String> {
    use proptest::option;
    (projection_strategy(), option::of(predicate_strategy()), 0u8..3).prop_map(
        |(proj, pred, extra)| {
            let mut sql = format!("SELECT {proj} FROM tlp_t");
            if let Some(p) = pred {
                sql.push_str(&format!(" WHERE {p}"));
                // extra: 0=无附加、1=AND 谓词、2=OR 谓词（轻度组合）
                if extra > 0 {
                    let joiner = if extra == 1 { " AND " } else { " OR " };
                    // 第二谓词也挂 x 上，保持 TLP 三分支对同一列闭合
                    sql.push_str(&format!("{joiner}x IS NOT NULL"));
                }
            }
            sql
        },
    )
}

// ── 预言 1：重执行确定性 ──────────────────────────────────────────────

proptest! {
    #![proptest_config(ProptestConfig::with_cases(150))]
    #[test]
    fn random_sql_reexecution_deterministic(
        rows in prop::collection::vec(tlp_row(), 1..60),
        sql in random_select(),
    ) {
        with_super_admin_result(|| {
            let db = open_db_with(&tlp_entity());
            insert_rows(&db, "tlp_t", &rows);

            let r1 = query_sorted_matrix(&db, &sql);
            let r2 = query_sorted_matrix(&db, &sql);
            if let Some(d) = diff_matrices(&r1, &r2) {
                eprintln!("[确定性] SQL={} 两次执行 diff: {}", sql, d);
            }
            prop_assert!(
                diff_matrices(&r1, &r2).is_none(),
                "同一 SQL 重执行结果必须全等：{}", sql
            );
            Ok(())
        })?;
    }
}

// ── 预言 2：随机谓词 TLP 守恒 ─────────────────────────────────────────

proptest! {
    #![proptest_config(ProptestConfig::with_cases(150))]
    #[test]
    fn random_predicate_tlp_partition(
        rows in prop::collection::vec(tlp_row(), 1..60),
        pred in predicate_strategy(),
    ) {
        with_super_admin_result(|| {
            let db = open_db_with(&tlp_entity());
            insert_rows(&db, "tlp_t", &rows);

            // 谓词挂 x 上（可 NULL），三分支并集必须等于全集
            let q  = query_sorted_matrix(&db, "SELECT id FROM tlp_t");
            let q1 = query_sorted_matrix(&db, &format!("SELECT id FROM tlp_t WHERE ({pred})"));
            let q2 = query_sorted_matrix(&db, &format!("SELECT id FROM tlp_t WHERE (NOT ({pred}))"));
            let q3 = query_sorted_matrix(&db, &format!("SELECT id FROM tlp_t WHERE (x IS NULL)"));

            let total = q1.len() + q2.len() + q3.len();
            if total != q.len() {
                eprintln!("[TLP] pred={} 全集={} 三分枝={}+{}+{}={}", pred, q.len(), q1.len(), q2.len(), q3.len(), total);
            }
            prop_assert_eq!(total, q.len(),
                "随机谓词 TLP 三分支之和={} 应等于全集={}", total, q.len());
            // 集合相等（排序后逐行比对即可——q1/q2/q3 内部无重复 id）
            let mut branches: Vec<Vec<String>> = q1.into_iter().chain(q2).chain(q3).collect();
            branches.sort();
            let mut full = q.clone();
            full.sort();
            prop_assert_eq!(branches, full, "三分支并集应与全集逐行一致");
            Ok(())
        })?;
    }
}

// ── 预言 3：聚合等价（随机数据上 SUM/COUNT/MIN/MAX 交叉校验）──────────

proptest! {
    #![proptest_config(ProptestConfig::with_cases(100))]
    #[test]
    fn random_aggregate_cross_check(
        rows in prop::collection::vec(tlp_row(), 1..60),
    ) {
        with_super_admin_result(|| {
            let db = open_db_with(&tlp_entity());
            insert_rows(&db, "tlp_t", &rows);

            let n_all = get_single_i64(&db, "SELECT COUNT(*) FROM tlp_t");
            let n_nonnull = get_single_i64(&db, "SELECT COUNT(x) FROM tlp_t");
            let n_null = get_single_i64(&db, "SELECT COUNT(*) FROM tlp_t WHERE x IS NULL");

            // COUNT(*) = COUNT(x) + COUNT(x IS NULL)：NULL 会计的独立性
            prop_assert_eq!(n_all, n_nonnull + n_null,
                "COUNT(*)={} 应等于 COUNT(x)={} + NULL行={}", n_all, n_nonnull, n_null);

            // COUNT(*) = COUNT(x>0) + COUNT(x<=0) + COUNT(x IS NULL)（TLP 在聚合上的形态）
            let n_pos = get_single_i64(&db, "SELECT COUNT(*) FROM tlp_t WHERE x > 0");
            let n_neg = get_single_i64(&db, "SELECT COUNT(*) FROM tlp_t WHERE x <= 0");
            prop_assert_eq!(n_all, n_pos + n_neg + n_null);

            // MIN <= MAX（数据非空时）；MIN(x)=MIN(x正)与MIN(x负)的较小者
            if n_nonnull > 0 {
                let mn = get_single_f64(&db, "SELECT MIN(x) FROM tlp_t");
                let mx = get_single_f64(&db, "SELECT MAX(x) FROM tlp_t");
                prop_assert!(mn <= mx, "MIN({}) 应 <= MAX({})", mn, mx);
            }
            Ok(())
        })?;
    }
}
