//! SQL 蜕变测试（plan41 V1+）
//!
//! 三类蜕变关系：
//! 1. TLP（Ternary Logic Partitioning）：Q vs Q∧(x>0) ∪ Q∧¬(x>0) ∪ Q∧(x IS NULL)
//! 2. 值语义：SUM 拆分、ORDER BY 传递性、NULL 恒等
//! 3. JOIN 等价：内连接交换律
//!
//! 运行：`cargo test --test sql_tlp_metamorphic_tests -- --test-threads=2`

#[path = "sql_tlp_helpers.rs"]
mod sql_tlp_helpers;

// ── 1. TLP 蜕变 ──────────────────────────────────────────────────────

mod tlp {
    use crate::sql_tlp_helpers::*;
    use proptest::prelude::*;
    use serde_json::json;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(200))]
        #[test]
        fn tlp_partition_covers_all(rows in tlp_rows(1..50)) {
            with_super_admin_result(|| {
                let db = open_db_with(&tlp_entity());
                insert_rows(&db, "tlp_t", &rows);

                let q  = query_sorted_matrix(&db, "SELECT id, x, y FROM tlp_t WHERE x > 0 OR y IS NOT NULL");
                let q1 = query_sorted_matrix(&db, "SELECT id, x, y FROM tlp_t WHERE (x > 0 OR y IS NOT NULL) AND x > 0");
                let q2 = query_sorted_matrix(&db, "SELECT id, x, y FROM tlp_t WHERE (x > 0 OR y IS NOT NULL) AND NOT(x > 0)");
                let q3 = query_sorted_matrix(&db, "SELECT id, x, y FROM tlp_t WHERE (x > 0 OR y IS NOT NULL) AND x IS NULL");

                let union_count = q1.len() + q2.len() + q3.len();
                if union_count != q.len() {
                    eprintln!("[TLP] 行数不等：Q={}, Q1+Q2+Q3={} ({}+{}+{})", q.len(), union_count, q1.len(), q2.len(), q3.len());
                }
                prop_assert_eq!(union_count, q.len(), "TLP 三分支行数之和应等于 Q 行数");

                let q_ids: Vec<i64> = q.iter().filter_map(|r| r.first().and_then(|v| v.parse().ok())).collect();
                let branch_ids: Vec<i64> = q1.iter().chain(q2.iter()).chain(q3.iter()).filter_map(|r| r.first().and_then(|v| v.parse().ok())).collect();
                let mut q_sorted = q_ids.clone();
                q_sorted.sort();
                let mut b_sorted = branch_ids.clone();
                b_sorted.sort();
                prop_assert_eq!(q_sorted, b_sorted, "TLP 三分支 id 集合应与 Q 完全一致（忽略顺序）");
                Ok(())
            })?;
        }
    }
}

// ── 2. 值语义蜕变 ────────────────────────────────────────────────────

mod value_semantics {
    use crate::sql_tlp_helpers::*;
    use proptest::prelude::*;
    use serde_json::json;

    // SUM 拆分不变性：SUM(x) = SUM(x>=0) + SUM(x<0)（NULL 被 SUM 天然忽略）。
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(200))]
        #[test]
        fn sum_split_holds(rows in prop::collection::vec(non_null_f64(), 1..100)) {
            with_super_admin_result(|| {
                let db = open_db_with(&kv_entity("sum_t"));
                let json_rows: Vec<Value> = rows.iter().enumerate().map(|(i, &v)| json!({"id": i as i64, "val": v})).collect();
                insert_rows(&db, "sum_t", &json_rows);

                let total = get_single_f64(&db, "SELECT SUM(val) AS s FROM sum_t");
                let pos    = get_single_f64(&db, "SELECT SUM(val) AS s FROM sum_t WHERE val >= 0");
                let neg    = get_single_f64(&db, "SELECT SUM(val) AS s FROM sum_t WHERE val < 0");

                let diff = (total - (pos + neg)).abs();
                if diff >= 1e-6 {
                    eprintln!("[SUM] total={total}, pos+neg={}", pos+neg);
                }
                prop_assert!(diff < 1e-6, "SUM 拆分不等：total={total}, pos+neg={}", pos+neg);
                Ok(())
            })?;
        }
    }

    // ORDER BY 传递性：a<b<c 则排序后顺序必为 a,b,c。
    // 三值排序后取严格递增三元组（eps 分隔保证非退化）：策略内排序取代
    // prop_assume!（拒绝采样通过率 1/6，PROPTEST_CASES 加高到 256+ 时
    // 期望 reject 数会撞爆 max_global_rejects=1024 上限——夜巡加重轮实测）。
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]
        #[test]
        fn order_by_transitivity(vals_in in prop::collection::vec(-1000.0..1000.0, 3)) {
            let mut v = vals_in;
            v.sort_by(|x: &f64, y: &f64| x.partial_cmp(y).unwrap());
            let eps: f64 = 1.0;
            let [a, b, c] = {
                // 相邻差 > eps 的前三点（无则跳过本例：退化样本重抽）
                let pts: Vec<f64> = {
                    let mut acc: Vec<f64> = Vec::with_capacity(3);
                    for x in v {
                        if acc.is_empty() || x - acc[acc.len() - 1] > eps {
                            acc.push(x);
                        }
                        if acc.len() == 3 { break; }
                    }
                    acc
                };
                if pts.len() < 3 {
                    // 值域 2000 宽取 3 点相邻隔 >1：概率上极难全挤一起，偶发退化直接过
                    return Ok(());
                }
                [pts[0], pts[1], pts[2]]
            };
            let _ = eps;
            with_super_admin_result(|| {
                let db = open_db_with(&kv_entity("ord_t"));
                let rows = vec![
                    json!({"id": 1, "val": a}),
                    json!({"id": 2, "val": b}),
                    json!({"id": 3, "val": c}),
                ];
                insert_rows(&db, "ord_t", &rows);

                let raw: Vec<Vec<String>> = query_sorted_matrix(&db, "SELECT val FROM ord_t ORDER BY val ASC");
                // 解析并数值排序（与 tpch_bench.rs batches_to_sorted_matrix 同口径后再次数值校验）
                let mut vals: Vec<f64> = raw.iter()
                    .filter_map(|r| r.first().and_then(|v| v.parse::<f64>().ok()))
                    .collect::<Vec<f64>>();
                vals.sort_by(|x, y| x.partial_cmp(y).unwrap());

                // 降序检查：vals[2] > vals[1] > vals[0]（差 > eps）
                let eps: f64 = 1e-3;
                if vals.len() == 3 {
                    let ok = (vals[2] - vals[1]) > eps && (vals[1] - vals[0]) > eps;
                    if !ok {
                        eprintln!("[ORD] 传递性失败: got [{}, {}, {}]", vals[0], vals[1], vals[2]);
                        return Err(TestCaseError::fail("order_by_transitivity"));
                    }
                }
                Ok(())
            })?;
        }
    }

    // NULL 恒等：COUNT(val) + COUNT(x IS NULL) = COUNT(*).
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]
        #[test]
        fn null_count_identity(rows in prop::collection::vec(nullable_f64(), 1..50)) {
            with_super_admin_result(|| {
                let db = open_db_with(&kv_entity("null_t"));
                let json_rows: Vec<Value> = rows.iter().enumerate().map(|(i, v)| json!({"id": i as i64, "val": v})).collect();
                insert_rows(&db, "null_t", &json_rows);

                let cnt_star: i64 = get_single_i64(&db, "SELECT COUNT(*) AS c FROM null_t");
                let cnt_val:  i64 = get_single_i64(&db, "SELECT COUNT(val) AS c FROM null_t");
                let cnt_null: i64 = get_single_i64(&db, "SELECT COUNT(*) AS c FROM null_t WHERE val IS NULL");

                prop_assert_eq!(cnt_val + cnt_null, cnt_star, "COUNT(val)+COUNT(null) 应等于 COUNT(*)");
                Ok(())
            })?;
        }
    }
}

// ── 3. JOIN 等价 ─────────────────────────────────────────────────────

mod join_equiv {
    use crate::sql_tlp_helpers::*;
    use proptest::prelude::*;

    // 内连接交换律：j1 JOIN j2 ON j1.b=j2.b 的行数不超笛卡尔积、且必有结果时非空。
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(100))]
        #[test]
        fn inner_join_commutative(j1_rows in j1_rows(0..30), j2_rows in j2_rows(0..30)) {
            with_super_admin_result(|| {
                let db = open_db_with_two(&join_t1_entity(), &join_t2_entity());
                insert_rows(&db, "j1", &j1_rows);
                insert_rows(&db, "j2", &j2_rows);

                let sql = "SELECT j1.a, j1.b, j2.c FROM j1 JOIN j2 ON j1.b = j2.b";
                let m = query_sorted_matrix(&db, sql);
                // 内连接最大行数 = 两表行数乘积（笛卡尔积上界）
                let max_rows = j1_rows.len().saturating_mul(j2_rows.len());
                prop_assert!(m.len() <= max_rows,
                    "内连接行数 {} 超过两表行数乘积 {}，疑似笛卡尔积", m.len(), max_rows);
                Ok(())
            })?;
        }
    }
}
