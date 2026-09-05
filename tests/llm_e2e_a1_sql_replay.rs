//! LLM-E2E A1 层——P6 万条 SQL corpus 重放（plan47 B4 §2.1）
//!
//! 语料来源：`target/llm-sql-gen/generated_queries.sql`（9,613 条去重 SQL，
//! 由 P6 = `benches/llm_sql_gen_poc.rs` 生成，该文件为同事所有，此处只读其
//! 产物、只移植其 harness）。TPC-H 8 表 schema + 最小种子从 P6 原样移植
//! （注释随代码迁移）。
//!
//! 判卷口径（V1 执行层）：语句可执行=通过；报错按"LLM 幻觉类/引擎类"二分
//! ——引擎类报错非零即潜在发现（打印样本人工定性）。
//! 结果级判卷（V2 TLP / V3 DuckDB 差分）为本文件后续扩展位。
//!
//! 运行门控：
//! ```text
//! cargo test --test llm_e2e_a1_sql_replay --features sql-full -- --ignored
//! ```
//! corpus 文件缺失时优雅跳过（target/ 不入库，P6 夜巡跑过才有）。
//! 环境变量：`A1_REPLAY_LIMIT`（默认 0=全量 9,613 条）。
#![cfg(feature = "sql-full")]

use pks_db::datafusion::PksSessionContext;
use pks_db::PksDb;

#[path = "tpch_fixture.rs"]
mod tpch_fixture;

use tpch_fixture::{init_tpch_db, with_super_admin};

/// 与 P6 一致：每条语句独立 PksSessionContext；Runtime 外提为单实例。
fn execute_sql_rows(db: &PksDb, rt: &tokio::runtime::Runtime, sql: &str) -> Result<usize, String> {
    with_super_admin(|| {
        let ctx = PksSessionContext::new(db);
        let result = rt.block_on(async { ctx.sql(sql).await }).map_err(|e| e.to_string())?;
        Ok(result.iter().map(|b| b.num_rows()).sum())
    })
}

/// "LLM 幻觉类"启发式：不存在的列/函数/表、方言误用、截断 SQL 等语料固有问题。
/// 注意：裸 `type_coercion`（无上下文）不算幻觉——那是🟡诊断质量发现
/// （错误消息丢失只剩变体名，plan47 台账登记）。
fn is_hallucination_class(err: &str) -> bool {
    let l = err.to_lowercase();
    ["column", "field", "function", "table", "unsupported", "invalid identifier", "no such", "parser", "syntax"]
        .iter()
        .any(|k| l.contains(k))
}

const CORPUS_PATH: &str = "target/llm-sql-gen/generated_queries.sql";

/// A1 重放主入口（--ignored）。V1 判卷：全量执行 P6 corpus，错误二分类汇报。
#[test]
#[ignore = "plan47 B4：A1 万条语料重放，显式运行（--features sql-full --ignored）"]
fn a1_p6_corpus_replay() {
    let path = std::path::Path::new(CORPUS_PATH);
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => {
            println!("跳过：{CORPUS_PATH} 不存在（先由 P6 夜巡生成语料）");
            return;
        }
    };
    let limit: usize = std::env::var("A1_REPLAY_LIMIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut statements: Vec<&str> = content
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if limit > 0 && statements.len() > limit {
        statements.truncate(limit);
    }
    println!("A1 重放开始：{} 条语句（limit={limit}）", statements.len());

    let db = init_tpch_db();
    let rt = tokio::runtime::Runtime::new().expect("tokio");
    let mut ok = 0usize;
    let mut hallucination = 0usize;
    let mut engine_errors: Vec<(usize, String)> = Vec::new();
    for (i, sql) in statements.iter().enumerate() {
        match execute_sql_rows(&db, &rt, sql) {
            Ok(_) => ok += 1,
            Err(e) => {
                if is_hallucination_class(&e) {
                    hallucination += 1;
                } else {
                    engine_errors.push((i, e.clone()));
                }
            }
        }
        if (i + 1) % 1000 == 0 {
            println!("  进度 {}/{}（ok={ok} 幻觉={hallucination} 引擎错={}）", i + 1, statements.len(), engine_errors.len());
        }
    }

    println!(
        "A1 重放完成：总数 {}｜通过 {ok}｜幻觉类 {hallucination}｜引擎类 {}",
        statements.len(),
        engine_errors.len()
    );
    for (i, e) in engine_errors.iter().take(10) {
        println!("  引擎类样本 #{}: {e}", i + 1);
    }
    // 结构断言：语料非空且全部执行到位（不因进度中断）
    assert!(!statements.is_empty(), "语料为空");
    assert_eq!(
        ok + hallucination + engine_errors.len(),
        statements.len(),
        "执行计数不闭合"
    );
}
