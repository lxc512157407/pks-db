//! LLM-E2E V2——TLP 蜕变判卷（plan47 B4 §2.1，结果级 oracle 第一块）
//!
//! 蜕变关系（元组分区测试，TLP）：对可分区查询 Q（单表、无聚合/JOIN/子查询/
//! 排序截断子句），以其主键列做奇偶分区 C：
//! ```text
//! rows(Q) == rows(Q ∧ C) ++ rows(Q ∧ ¬C)     （多重集合相等）
//! ```
//! 判卷对象：P6 corpus（`target/llm-sql-gen/generated_queries.sql`）中
//! 满足可分区条件的子集。不变量被违反 = 引擎潜在正确性缺陷（打印样本定性）。
//!
//! 矩阵执行自带错误安全版（错误返回 Err 而非 panic），单 Runtime 外提；
//! 值格式化用 `array_value_to_string`（同列同类型 → 跨查询格式稳定）。
//!
//! 运行门控：
//! ```text
//! cargo test --test llm_e2e_v2_tlp_replay --features sql-full -- --ignored --nocapture
//! ```
//! 环境变量：`V2_TLP_LIMIT`（默认 0=全量符合条件子集）。
#![cfg(feature = "sql-full")]

#[path = "tpch_fixture.rs"]
mod tpch_fixture;

use datafusion::arrow::util::display::array_value_to_string;
use pks_db::PksDb;
use pks_db::datafusion::PksSessionContext;
use tpch_fixture::{init_tpch_db, with_super_admin};

const CORPUS_PATH: &str = "target/llm-sql-gen/generated_queries.sql";

/// TPC-H 表 → 非空 I64 主键列（分区谓词的载体，NULL 三值逻辑免疫）。
fn pk_column(table: &str) -> Option<&'static str> {
    match table {
        "nation" => Some("n_nationkey"),
        "region" => Some("r_regionkey"),
        "supplier" => Some("s_suppkey"),
        "customer" => Some("c_custkey"),
        "part" => Some("p_partkey"),
        "partsupp" => Some("ps_pk"),
        "orders" => Some("o_orderkey"),
        "lineitem" => Some("l_pk"),
        _ => None,
    }
}

/// 顶层 `WHERE` 定位（跳过单引号字符串字面量，词边界对齐）。返回字节偏移。
fn find_top_level_where(q: &str) -> Option<usize> {
    let bytes = q.as_bytes();
    let mut in_str = false;
    let mut i = 0;
    while i + 6 <= bytes.len() {
        if bytes[i] == b'\'' {
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && q[i..i + 6].eq_ignore_ascii_case("where ") {
            let prev_ok = i == 0 || {
                let p = bytes[i - 1];
                !(p.is_ascii_alphanumeric() || p == b'_')
            };
            if prev_ok {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// 可分区判定 + 分区对构造。返回 None = 不满足保守条件（跳过）。
fn partition_pair(q: &str) -> Option<(String, String)> {
    let l = q.to_ascii_lowercase();
    let t = l.trim_start();
    if !t.starts_with("select") {
        return None;
    }
    // 保守排除：括号（子查询/函数/IN 列表）、多表、聚合后置子句、集合操作
    for kw in [
        "(", "join", "group by", "having", "union", "order by", "limit", "offset", "distinct",
    ] {
        if l.contains(kw) {
            return None;
        }
    }
    let from_count = l.match_indices(" from ").count();
    if from_count != 1 {
        return None;
    }
    // 解析 FROM 后的表名与可选别名
    let from_pos = l.find(" from ").unwrap() + " from ".len();
    let rest = q[from_pos..].trim_start();
    let mut tokens = rest.split_whitespace();
    let table = tokens.next()?.trim_matches(&['"', '`'][..]).to_string();
    let col = pk_column(&table)?;
    let qualifier = match tokens.next() {
        Some(a) if !["where", "group", "order", "limit", "having", "union"].contains(&a.to_lowercase().as_str()) => {
            let a = a.trim_matches(&['"', '`'][..]).trim_end_matches(',');
            if a.eq_ignore_ascii_case("as") {
                // FROM t AS alias 形式
                tokens.next().map(|x| format!("{}.", x.trim_matches(&['"', '`'][..]))).unwrap_or_default()
            } else {
                format!("{}.", a)
            }
        }
        _ => String::new(),
    };
    let c_even = format!("({qualifier}{col} % 2) = 0");
    // ¬C 必须直接取 C_even 的否定——若写成 NOT(col%2=1) 会恒等于 col%2=0，
    // 两个分区都含偶数行（首跑 50→25+25 内容翻倍的根因，出题官自摆乌龙）
    let c_not_even = format!("NOT {c_even}");
    match find_top_level_where(q) {
        Some(w) => {
            let head = &q[..w + 5]; // 含 "where"
            let cond = &q[w + 5..];
            Some((
                format!("{head} ({cond}) AND {c_even}"),
                format!("{head} ({cond}) AND {c_not_even}"),
            ))
        }
        None => Some((format!("{q} WHERE {c_even}"), format!("{q} WHERE {c_not_even}"))),
    }
}

/// 错误安全矩阵执行：返回排序后的行矩阵（值统一 `array_value_to_string`）。
fn query_matrix(db: &PksDb, rt: &tokio::runtime::Runtime, sql: &str) -> Result<Vec<Vec<String>>, String> {
    with_super_admin(|| {
        let ctx = PksSessionContext::new(db);
        let batches = rt.block_on(async { ctx.sql(sql).await }).map_err(|e| e.to_string())?;
        let mut rows = Vec::new();
        for b in &batches {
            for r in 0..b.num_rows() {
                let mut row = Vec::with_capacity(b.num_columns());
                for c in 0..b.num_columns() {
                    let col = b.column(c);
                    let cell = if col.is_null(r) {
                        "\u{0}NULL".to_string()
                    } else {
                        array_value_to_string(col, r).map_err(|e| e.to_string())?
                    };
                    row.push(cell);
                }
                rows.push(row);
            }
        }
        rows.sort();
        Ok(rows)
    })
}

#[test]
#[ignore = "plan47 B4：V2 TLP 蜕变重放（--features sql-full --ignored --nocapture）"]
fn a1_tlp_partition_invariant() {
    let content = match std::fs::read_to_string(CORPUS_PATH) {
        Ok(c) => c,
        Err(_) => {
            println!("跳过：{CORPUS_PATH} 不存在（先由 P6 夜巡生成语料）");
            return;
        }
    };
    let limit: usize = std::env::var("V2_TLP_LIMIT").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut statements: Vec<&str> = content.split(';').map(str::trim).filter(|s| !s.is_empty()).collect();
    if limit > 0 && statements.len() > limit {
        statements.truncate(limit);
    }

    let db = init_tpch_db();
    let rt = tokio::runtime::Runtime::new().expect("tokio");
    let mut checked = 0usize;
    let mut invalid_sql = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for (i, q) in statements.iter().enumerate() {
        let Some((q2, q3)) = partition_pair(q) else {
            continue;
        };
        let m1 = match query_matrix(&db, &rt, q) {
            Ok(m) => m,
            // LLM 语料固有的无效 SQL（未声明别名/幻觉列等）——报错正确，无不变量可验，跳过
            Err(_) => {
                invalid_sql += 1;
                continue;
            }
        };
        let (m2, m3) = match (query_matrix(&db, &rt, &q2), query_matrix(&db, &rt, &q3)) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(e), _) | (_, Err(e)) => {
                failures.push(format!("#{i} 分区查询失败:\n  Q2={q2}\n  Q3={q3}\n  err={e}"));
                continue;
            }
        };
        let mut parts = m2.clone();
        parts.extend(m3.iter().cloned());
        parts.sort();
        if parts != m1 {
            failures.push(format!(
                "#{i} 分区不变量违反：|Q|={} vs |Q∧C|+|Q∧¬C|={}+={}\n  Q={q}\n  Q2={q2}",
                m1.len(),
                m2.len(),
                m3.len()
            ));
        }
        checked += 1;
        if checked % 500 == 0 {
            println!("  进度：已检 {checked}（语料位置 {}/{}，失败 {}）", i + 1, statements.len(), failures.len());
        }
    }

    println!(
        "V2 TLP 完成：语料 {} 条｜可分区已检 {checked}｜无效 SQL 跳过 {invalid_sql}｜不变量违反 {}",
        statements.len(),
        failures.len()
    );
    for f in failures.iter().take(10) {
        println!("  ✗ {f}");
    }
    assert!(
        failures.is_empty(),
        "TLP 分区不变量违反 {} 处（每处=引擎正确性候选，样本见上）",
        failures.len()
    );
}
