#![cfg(feature = "sql-full")]
//! 双通道差分语料的路由 pin 复验（plan66 S1 / A1 轨道）
//!
//! 语料 `corpus/pks-native/differential/*.slt` 每条 query 记录头部有
//! `# route:` pin 注释（生成器 `scripts/slt_dualpath_gen.py` 写入）。本测试
//! 用**真实仲裁代码**复验 pin，防两类静默退化（都会让差分语料假绿）：
//!
//! 1. **A 侧换了路**：裸投影 A 记录若被 `is_complex_statement` 判复杂 → 走
//!    DataFusion，两侧都 DF，双通道对拍退化为单通道。
//! 2. **A 侧被 translator 拒绝**：结构上简单但 `translate_statement_to_dsqp`
//!    失败 → router 静默回退 DF（route.rs 的 `if let Ok(...)` 分支），同样退化。
//!    complexity 判定只看形状，不看 translator 支持面——两者必须都 pin。
//!
//! B 侧断言 `is_complex_statement == true`（CTE/派生表/DISTINCT/表达式别名
//! 四形态均命中守卫），确保 B 记录确实落 DataFusion 兜底。
//!
//! 仲裁语义变更（如 plan65 调整路由）时本测试先红 → 人工复核语料与 pin，
//! 而不是让语料的路径意图静默漂移。
//!
//! 运行：cargo test --test dualpath_route_pin_tests --features sql-full

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use pks_db::datafusion::router_utils::is_complex_statement;
use pks_db::datafusion::sql_compat::parser::parse_sql;
use pks_db::datafusion::sql_compat::translator::translate_statement_to_dsqp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    Dsqp,
    Df,
}

struct PinnedRecord {
    line_no: usize,
    route: Route,
    shape: String,
    sql: String,
}

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/pks-native/differential")
}

fn slt_files() -> Vec<PathBuf> {
    let dir = corpus_dir();
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("读语料目录失败 {}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "slt"))
        .collect();
    files.sort();
    files
}

fn parse_pins(path: &Path) -> Vec<PinnedRecord> {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("读 {} 失败: {e}", path.display()));
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = Vec::new();
    let mut pending: Option<(Route, String)> = None;
    let mut i = 0;
    while i < lines.len() {
        let s = lines[i].trim();
        if let Some(rest) = s.strip_prefix("# route:") {
            let rest = rest.trim();
            if rest.starts_with("a=dsqp") {
                pending = Some((Route::Dsqp, String::new()));
            } else if let Some(shape) = rest.strip_prefix("b=df") {
                let shape = shape
                    .trim()
                    .strip_prefix("shape=")
                    .unwrap_or("")
                    .to_string();
                pending = Some((Route::Df, shape));
            }
        } else if s.starts_with("query ") {
            let sql = lines
                .get(i + 1)
                .map(|l| l.trim().to_string())
                .unwrap_or_default();
            let (route, shape) = pending.take().unwrap_or_else(|| {
                panic!("{}:{}: query 记录缺 `# route:` pin 注释", path.display(), i + 1)
            });
            out.push(PinnedRecord {
                line_no: i + 1,
                route,
                shape,
                sql,
            });
        }
        i += 1;
    }
    out
}

#[test]
fn differential_route_pins_hold() {
    let files = slt_files();
    assert!(
        !files.is_empty(),
        "differential/ 下没有 .slt（先跑 py scripts/slt_dualpath_gen.py）"
    );

    let mut total_pairs = 0usize;
    let mut shapes: BTreeMap<String, usize> = BTreeMap::new();
    for path in &files {
        let recs = parse_pins(path);
        assert!(
            recs.len() % 2 == 0,
            "{}: 记录数 {} 非偶数（A/B 必须成对）",
            path.display(),
            recs.len()
        );
        for (k, pair) in recs.chunks(2).enumerate() {
            let a = &pair[0];
            let b = &pair[1];
            assert_eq!(
                a.route,
                Route::Dsqp,
                "{}:{}（第 {} 对 A 记录）route pin 非 a=dsqp",
                path.display(),
                a.line_no,
                k + 1
            );
            assert_eq!(
                b.route,
                Route::Df,
                "{}:{}（第 {} 对 B 记录）route pin 非 b=df",
                path.display(),
                b.line_no,
                k + 1
            );

            // ── A 侧：形状非复杂 + translator 直译成功（双层 pin）──
            let stmts = parse_sql(&a.sql).unwrap_or_else(|e| {
                panic!("{}:{} A 侧 SQL 解析失败: {e}\n SQL: {}", path.display(), a.line_no, a.sql)
            });
            assert_eq!(stmts.len(), 1, "{}:{} A 侧应为单语句", path.display(), a.line_no);
            assert!(
                !is_complex_statement(&stmts[0]),
                "{}:{} A 侧被判复杂 → 会走 DF，双通道退化（仲裁漂移？）\n SQL: {}",
                path.display(),
                a.line_no,
                a.sql
            );
            if let Err(e) = translate_statement_to_dsqp(stmts[0].clone()) {
                panic!(
                    "{}:{} A 侧 translator 拒绝 → router 静默回退 DF，双通道退化\n SQL: {}\n err: {e}",
                    path.display(),
                    a.line_no,
                    a.sql
                );
            }

            // ── B 侧：命中 complexity 守卫 → 必落 DataFusion ──
            let stmts_b = parse_sql(&b.sql).unwrap_or_else(|e| {
                panic!("{}:{} B 侧 SQL 解析失败: {e}\n SQL: {}", path.display(), b.line_no, b.sql)
            });
            assert_eq!(stmts_b.len(), 1, "{}:{} B 侧应为单语句", path.display(), b.line_no);
            assert!(
                is_complex_statement(&stmts_b[0]),
                "{}:{} B 侧未命中 complexity 守卫 → 可能走 DSQP（B 形态失效，差分退化）\n SQL: {}",
                path.display(),
                b.line_no,
                b.sql
            );

            *shapes.entry(b.shape.clone()).or_insert(0) += 1;
            total_pairs += 1;
        }
    }

    eprintln!(
        "[dualpath-pin] files={} pairs={} shapes={:?}",
        files.len(),
        total_pairs,
        shapes
    );
    assert!(
        total_pairs >= 300,
        "差分对数 {total_pairs} < 300（plan66 S1 MVP 验收：4 族 × 75 对）"
    );
    assert!(
        shapes.contains_key("cte") && shapes.contains_key("derived") && shapes.contains_key("distinct"),
        "B 形态覆盖缺项（需 cte/derived/distinct 至少各一）: {shapes:?}"
    );
}
