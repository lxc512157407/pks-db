use super::*;



#[test]

fn tpch_rows() {

    let md = "# TPC-H 基准报告 SF=0.5（verify）\n\n| Q1 | 2 | 1755.5 | ✅ OK |\n| Q7 | 12 | 6095.0 | ❌ FAIL |\n| 66 | x | y | z |";

    let o = adapt_tpch(md, "x.md").unwrap();

    assert_eq!((o.total, o.passed, o.failed), (2, 1, 1));

    assert_eq!(o.status, "partial");

    assert_eq!(o.metrics.len(), 4); // 2 行 × (median_ms + rows)

    assert_eq!(o.failures.len(), 1);

    // SF 口径守卫（P3d 实测：SF=3 毒数据曾入库）：非 SF=0.5 头一律拒收

    assert!(adapt_tpch("# TPC-H 基准报告（等效规范 SF=3，180,000,000 行 lineitem）\n| Q1 | 2 | 1 | ✅ OK |", "x.md").is_err());

    assert!(adapt_tpch("# TPC-H\n| Q1 | 2 | 1 | ✅ OK |", "x.md").is_err());

    assert!(adapt_tpch("", "x.md").is_err());

}



#[test]

fn truncate_boundary() {

    assert_eq!(truncate_chars("abc", 5), "abc");

    let long = "x".repeat(400);

    assert_eq!(truncate_chars(&long, 300).chars().count(), 300);

    let cn = "测".repeat(400); // 中文按 char 边界截断，不出 panic/乱码

    assert_eq!(truncate_chars(&cn, 300).chars().count(), 300);

}



#[test]

fn median_and_qnum() {

    let mut v = vec![3.0, 1.0, 2.0];

    assert_eq!(median_sorted(&mut v), 2.0);

    let mut v = vec![4.0, 1.0, 3.0, 2.0];

    assert_eq!(median_sorted(&mut v), 2.5);

    assert_eq!(median_sorted(&mut Vec::new()), 0.0);

    assert_eq!(q_num("Q2"), 2);

    assert_eq!(q_num("Q10"), 10);

    assert_eq!(q_num("Q22"), 22);

    // 自然序验证：Q2 < Q10 < Q22（字典序会把 Q10 排在 Q2 前）

    let mut qs = vec!["Q22", "Q2", "Q10"];

    qs.sort_by_key(|c| q_num(c));

    assert_eq!(qs, vec!["Q2", "Q10", "Q22"]);

}



#[test]

fn fuzz_transcript() {

    let log = "=== fuzz_a start: 15:45:33\n[fuzz_a] cov: 0\n=== fuzz_a done: 15:46:33\n[fuzz_a] exit code: 1\n\

               === fuzz_b start: 16:00:00\n=== fuzz_b done: 16:00:10\n[fuzz_b] exit code: 0\n";

    let o = adapt_fuzz(log, "watch_session.log").unwrap();

    assert_eq!((o.total, o.passed), (2, 1));

    assert_eq!(o.metrics.len(), 6); // 2 target × 3 指标

    let dur = o.metrics

        .iter()

        .find(|m| m.case_name == "fuzz_a" && m.metric_name == "duration_ms")

        .unwrap()

        .metric_value;

    assert_eq!(dur, 60000.0);

}



#[test]

fn mutants_and_census() {

    let m = adapt_mutants(

        r#"{"total_mutants":656,"missed":324,"caught":298,"timeout":0,"unviable":34,"success":0}"#,

        "x",

    )

    .unwrap();

    assert_eq!((m.total, m.passed), (656, 298));

    let score = m.metrics.iter().find(|x| x.metric_name == "score").unwrap().metric_value;

    assert!((score - 47.91).abs() < 0.1);

    let c = adapt_census(

        r#"{"generated":9613,"executed_ok":9241,"executed_fail":372,"fragile_count":0}"#,

        "y",

    )

    .unwrap();

    assert_eq!((c.total, c.passed), (9613, 9241));

}

