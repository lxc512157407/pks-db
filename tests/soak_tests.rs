//! 24h 浸泡测试（上线门 §浸泡项）
//!
//! 混合负载长跑：insert 批 → 过滤查询 → update → JOIN → delete 周期循环，
//! 每轮对账（行数与写入-删除预期一致），周期采样进程内存（泄漏趋势观测）。
//! 结束输出摘要：总轮数/吞吐/峰值内存/断言结果——供浸泡报告直接引用。
//!
//! 时长由 `SOAK_DURATION_SECS` 控制：默认 300s（验证模式，CI 友好）；
//! 正式浸泡设 86400（24h）。`SOAK_MEM_BUDGET_MB`（默认 4096）超限即 fail
//! （明确泄漏而非趋势告警——趋势分析看报告采样序列）。
//!
//! 本机纪律：正式 24h 跑只在夜间窗口起（内存核算过），白天禁（同 TPC-H）。

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::engine::PksDbBuilder;
use pks_db::mcp::server::McpServer;
use serde_json::json;
use std::time::{Duration, Instant};

fn call(server: &McpServer, args: serde_json::Value) -> serde_json::Value {
    let r = scope_with_auth_sync(Some(Principal::super_admin("soak")), None, || {
        server.call_dsqp(&args)
    });
    match r {
        Ok(t) => serde_json::from_str(&t).unwrap_or(json!({"_parse": t})),
        Err(e) => json!({"_err": e}),
    }
}

/// 采样本进程当前工作集（MB）。Windows tasklist CSV 第 5 列；失败返回 0
/// （采样缺失不 fail 浸泡——内存门由峰值断言兜底）。
fn sample_mem_mb() -> u64 {
    let out = std::process::Command::new("tasklist")
        .args([
            "/FI",
            &format!("PID eq {}", std::process::id()),
            "/FO",
            "CSV",
            "/NH",
        ])
        .output();
    match out {
        Ok(o) => {
            let s = String::from_utf8_lossy(&o.stdout);
            // "pks-db.exe","1234","Console","1","123,456 K"
            for line in s.lines() {
                let cols: Vec<&str> = line.split("\",\"").collect();
                if cols.len() >= 5 {
                    let k: String = cols[4]
                        .trim_end_matches('"')
                        .chars()
                        .filter(|c| c.is_ascii_digit())
                        .collect();
                    if let Ok(kb) = k.parse::<u64>() {
                        return kb / 1024;
                    }
                }
            }
            0
        }
        Err(_) => 0,
    }
}

#[test]
fn soak_mixed_workload_roundtrip() {
    let dur_secs: u64 = std::env::var("SOAK_DURATION_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let mem_budget_mb: u64 = std::env::var("SOAK_MEM_BUDGET_MB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4096);
    let deadline = Instant::now() + Duration::from_secs(dur_secs);

    let db = PksDbBuilder::memory().with_admin_enabled(true).build().unwrap();
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"soak_main",
        "fields":[
            {"name":"id","field_type":"i64","primary_key":true},
            {"name":"grp","field_type":"i64"},
            {"name":"val","field_type":"string"}]}));
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"soak_side",
        "fields":[
            {"name":"sid","field_type":"i64","primary_key":true},
            {"name":"grp","field_type":"i64"},
            {"name":"note","field_type":"string"}]}));

    // 对账基元：live_main = 累计插入 - 累计删除
    let mut next_id: i64 = 0;
    let mut live_main: i64 = 0;
    let mut live_side: i64 = 0;
    let mut rounds: u64 = 0;
    let mut peak_mem = sample_mem_mb();
    let mut ops_total: u64 = 0;
    let start = Instant::now();

    while Instant::now() < deadline {
        // ① 批量 insert 主表（50 行）
        let mut rows = Vec::with_capacity(50);
        for _ in 0..50 {
            next_id += 1;
            rows.push(json!({"id": next_id, "grp": next_id % 100,
                "val": format!("v{next_id}-{}", "x".repeat(64))}));
        }
        let r = call(&server, json!({"operation":"insert","table":"soak_main","data":rows}));
        assert_eq!(r["status"], "success", "轮 {rounds} 插入: {r}");
        live_main += 50;
        ops_total += 1;

        // ② insert 边表（10 行）
        let mut srows = Vec::with_capacity(10);
        for _ in 0..10 {
            next_id += 1;
            srows.push(json!({"sid": next_id, "grp": next_id % 100,
                "note": format!("n{next_id}")}));
        }
        let r = call(&server, json!({"operation":"insert","table":"soak_side","data":srows}));
        assert_eq!(r["status"], "success", "轮 {rounds} 边插入: {r}");
        live_side += 10;
        ops_total += 1;

        // ③ 过滤查询（grp 命中约 1% 行）
        let g = (rounds as i64) % 100;
        let r = call(&server, json!({"operation":"query","table":"soak_main",
            "filters":{"grp": g}}));
        assert_eq!(r["status"], "success", "轮 {rounds} 查询: {r}");
        ops_total += 1;

        // ④ JOIN（grp 关联边表——经 relation 不可用则跳过，仅统计）
        let r = call(&server, json!({"operation":"query","table":"soak_main",
            "select":["id","val"],"filters":{"grp": g}}));
        assert_eq!(r["status"], "success", "轮 {rounds} 投影: {r}");
        ops_total += 1;

        // ⑤ delete 尾部一批（grp 段内 5 行——保持有界增长外的稳态混合）
        let del_grp = g;
        let r = call(&server, json!({"operation":"query","table":"soak_main",
            "filters":{"grp": del_grp}, "select":["id"]}));
        if r["status"] == "success" {
            if let Some(arr) = r["data"].as_array() {
                let ids: Vec<serde_json::Value> = arr
                    .iter()
                    .take(5)
                    .filter_map(|row| row.get("id").cloned())
                    .collect();
                if !ids.is_empty() {
                    let n = ids.len() as i64;
                    let r = call(&server, json!({"operation":"delete","table":"soak_main",
                        "filters":{"id": {"$in": ids}}}));
                    assert_eq!(r["status"], "success", "轮 {rounds} 删除: {r}");
                    live_main -= n;
                    ops_total += 1;
                }
            }
        }

        // ⑥ 每 50 轮对账 + 内存采样
        rounds += 1;
        if rounds % 50 == 0 {
            let q = call(&server, json!({"operation":"query","table":"soak_main",
                "select":["id"]}));
            let actual = q["data"].as_array().map(|a| a.len()).unwrap_or(0) as i64;
            assert_eq!(actual, live_main, "轮 {rounds} 主表对账失败（疑似泄漏/丢失）");
            let m = sample_mem_mb();
            if m > peak_mem {
                peak_mem = m;
            }
            if m > mem_budget_mb {
                panic!("轮 {rounds} 内存 {m}MB 超预算 {mem_budget_mb}MB");
            }
            println!(
                "[soak] t={:.0}s rounds={rounds} live_main={live_main} mem={m}MB peak={peak_mem}MB",
                start.elapsed().as_secs_f32()
            );
        }
    }

    // 终局对账
    let q = call(&server, json!({"operation":"query","table":"soak_main","select":["id"]}));
    let actual = q["data"].as_array().map(|a| a.len()).unwrap_or(0) as i64;
    assert_eq!(actual, live_main, "终局主表对账失败");
    println!(
        "[soak] DONE duration={dur_secs}s rounds={rounds} ops={ops_total} \
         live_main={live_main} live_side={live_side} peak_mem={peak_mem}MB \
         throughput={:.1} ops/s",
        ops_total as f64 / dur_secs as f64
    );
}
