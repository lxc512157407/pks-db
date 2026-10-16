//! v14 挂死终极定位（B78 后续）：复刻 runner 的 OS 线程 + block_on 装置。
//! 重放测试证明：setup+aggregates 全序列在 tokio 原生多线程 runtime 下不挂。
//! runner 的差异装置 = 专属 OS 线程内 `handle.block_on(...)`（外部多线程
//! rt 的 Handle 被 spawn 出的线程 block）。若挂死 SQL 的执行链中有任何
//! await 点依赖「本 OS 线程让出后无人唤醒」的假设，block_on 嵌套会互锁。
//! 本测试逐层叠加装置找出互锁层：
//! A. 多线程 rt + 直接 await（对照组，已知不挂）
//! B. 专用 OS 线程 + handle.block_on 包裹同一语句序列
//! C. B + 前置 setup 重放（毒化依赖）

use std::sync::Arc;
use std::time::Duration;

use pks_datafusion::auth::{Principal, scope_principal};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hardkill_thread_blockon_device_replay() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let setup: Vec<(usize, String)> = serde_json::from_str::<Vec<serde_json::Value>>(
        &std::fs::read_to_string(manifest.join("../../target/setup_stmts.json")).expect("setup json"),
    )
    .expect("parse")
    .into_iter()
    .map(|v| (v["line"].as_u64().unwrap() as usize, v["sql"].as_str().unwrap().to_string()))
    .collect();

    let db = Arc::new(pks_datafusion::engine::PksDb::open_memory().expect("open_memory"));
    let mk_router = || Arc::new(pks_datafusion::router::PksSqlRouter::new(Arc::clone(&db)));
    let hang_sql = "select sum(null::int4) from generate_series(1,3);".to_string();

    // ── B/C 合体：setup 重放（当前线程 await）→ 挂死语句在专用 OS 线程
    //    block_on 执行（run_record_hard_kill 同款装置）──
    let setup_router = mk_router();
    for (_, sql) in &setup {
        let _ = scope_principal(
            Some(Principal::super_admin("slt-corpus")),
            async { setup_router.execute(sql.as_str()).await },
        )
        .await;
    }
    println!("setup replayed ({}), now hard-kill device probe", setup.len());

    let hang_router = mk_router(); // aggregates.slt 文件级新会话
    let handle = tokio::runtime::Handle::current();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let join = std::thread::Builder::new()
        .name("slt-stmt-hardkill".into())
        .spawn(move || {
            let sql = hang_sql.clone();
            let out = handle.block_on(async {
                scope_principal(
                    Some(Principal::super_admin("slt-corpus")),
                    async move { hang_router.execute(sql.as_str()).await },
                )
                .await
                .map(|_| "OK".to_string())
                .unwrap_or_else(|e| format!("ERR: {e}"))
            });
            let _ = tx.send(out);
        })
        .expect("spawn");
    match rx.recv_timeout(Duration::from_secs(15)) {
        Ok(out) => println!("hard-kill device result: {out}"),
        Err(_) => panic!("HANG in OS-thread block_on device (after setup replay)"),
    }
    drop(join);
}
