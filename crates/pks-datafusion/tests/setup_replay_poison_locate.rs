//! v14 挂死根因定位（B78 后续，2026-10-16）：setup 重放二分。
//! 挂死形态：`select sum(null::int4) from generate_series(1,3);` 在
//! [00_test_setup.slt + aggregates.slt] 共享 catalog 下 60s 挂死；
//! 单独跑同语句 0.07s 正常。本测试逐条重放 setup 语句，每 N 条后试跑
//! 挂死语句（15s 超时），定位毒化点。

use std::sync::Arc;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setup_replay_locates_poison_statement() {
    // cargo test 的 cwd = crate 根（crates/pks-datafusion）
    let json_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/setup_stmts.json");
    let stmts: Vec<(usize, String)> = serde_json::from_str::<Vec<serde_json::Value>>(
        &std::fs::read_to_string(&json_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", json_path.display())),
    )
    .expect("parse")
    .into_iter()
    .map(|v| {
        (
            v["line"].as_u64().unwrap() as usize,
            v["sql"].as_str().unwrap().to_string(),
        )
    })
    .collect();
    assert!(!stmts.is_empty(), "setup 语句集为空");

    let db = Arc::new(pks_datafusion::engine::PksDb::open_memory().expect("open_memory"));
    // runner 同款装置：每"文件"新 router 挂同一 db + scope_principal(super_admin)
    let mk_router = || std::sync::Arc::new(pks_datafusion::router::PksSqlRouter::new(Arc::clone(&db)));
    let router = mk_router();
    use pks_datafusion::auth::{Principal, scope_principal};

    let hang_sql = "select sum(null::int4) from generate_series(1,3);";

    for (idx, (line, sql)) in stmts.iter().enumerate() {
        // runner 同款包裹（slt_corpus_runner.rs:447）
        let _ = scope_principal(
            Some(Principal::super_admin("slt-corpus")),
            async { router.execute(sql).await },
        ).await;
        // 同款包裹探针（15s 超时）
        let probe = tokio::time::timeout(
            Duration::from_secs(15),
            scope_principal(
                Some(Principal::super_admin("slt-corpus")),
                async { router.execute(hang_sql).await },
            ),
        )
        .await;
        if probe.is_err() {
            panic!(
                "HANG (with scope_principal) after setup line {} (stmt #{}/{}, SQL: {})",
                line,
                idx + 1,
                stmts.len(),
                sql.chars().take(80).collect::<String>()
            );
        }
    }
    println!("no hang after full setup replay with scope_principal ({} stmts)", stmts.len());

    // 二段：setup 后换新 router（文件级新会话装置，aggregates.slt 的真实形态）
    let router2 = mk_router();
    let probe = tokio::time::timeout(
        Duration::from_secs(15),
        scope_principal(
            Some(Principal::super_admin("slt-corpus")),
            async { router2.execute(hang_sql).await },
        ),
    )
    .await;
    if probe.is_err() {
        panic!("HANG with fresh router after setup (cross-session poison)");
    }
    println!("no hang with fresh router either");

    // 三段：完整复刻 [setup 41 条 + aggregates 前 4 条 + 挂死语句]（runner 的
    // 真实序列——包括文件切换点的新 router），任何一步挂 = 找到毒化点
    let agg: Vec<(usize, String)> = serde_json::from_str::<Vec<serde_json::Value>>(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/agg_before_hang.json"),
        )
        .expect("agg_before_hang.json"),
    )
    .expect("parse agg")
    .into_iter()
    .map(|v| (v["line"].as_u64().unwrap() as usize, v["sql"].as_str().unwrap().to_string()))
    .collect();
    let router3 = mk_router(); // aggregates.slt 的文件级新会话
    for (line, sql) in agg.iter() {
        let probe = tokio::time::timeout(
            Duration::from_secs(15),
            scope_principal(
                Some(Principal::super_admin("slt-corpus")),
                async { router3.execute(sql.as_str()).await },
            ),
        )
        .await;
        match probe {
            Err(_elapsed) => panic!("HANG at aggregates line {line}: {sql}"),
            Ok(Err(e)) => println!("agg line {line}: err (ok): {e}"),
            Ok(Ok(_)) => println!("agg line {line}: ok"),
        }
    }
    println!("full sequence replayed: no hang ({} agg stmts incl. target)", agg.len());

    // 四段：无尾分号形态（runner 分号切分重拼后的真实执行文本）+ 前序查询
    // 全量形态：aggtest 建表 + avg + any_value + 无分号挂死语句
    let router4 = mk_router();
    for sql in [
        "CREATE TABLE aggtest (\n\ta \t\t\tint2,\n\tb\t\t\tfloat4\n)",
        "SELECT avg(four) AS avg_1 FROM onek",
        "SELECT any_value(v) FROM (VALUES (NULL)) AS v (v)",
        "select sum(null::int4) from generate_series(1,3)", // 无尾分号（重拼形态）
    ] {
        let probe = tokio::time::timeout(
            Duration::from_secs(15),
            scope_principal(
                Some(Principal::super_admin("slt-corpus")),
                async { router4.execute(sql).await },
            ),
        )
        .await;
        match probe {
            Err(_) => panic!("HANG no-semicolon form: {sql}"),
            Ok(Err(e)) => println!("nosemi: err {e}"),
            Ok(Ok(r)) => {
                let batch_info = match &r {
                    pks_datafusion::router::RouteResult::DataFusion(b)
                    | pks_datafusion::router::RouteResult::DataFusionCacheHit(b) => {
                        format!("{} batches, {} rows total", b.len(), b.iter().map(|x| x.num_rows()).sum::<usize>())
                    }
                    other => format!("{other:?}"),
                };
                println!("nosemi ok: {batch_info}");
            }
        }
    }
}
