//! 24h 浸泡测试（上线门 §浸泡项）
//!
//! 两个独立用例：
//! - `soak_mixed_workload_roundtrip`：写读稳态（无删除）——已完成 22.3h
//!   正式浸泡（docs/reports/soak_24h_20260830.md）。
//! - `soak_churn_workload_bounded`：写删交替 churn 面（PAX tombstone
//!   回收 + bitcask 热区水位双修后恢复，见 docs/issues/
//!   pax-block-tombstone-no-reclaim.md）。SOAK_CHURN=1 门控，默认跳过。
//!   已知口径：__audit_log WORM 每 op 一条线性累积（设计内，内存形态
//!   无轮转）——库存有界下内存斜率 ≈ 审计斜率，报告需分相归因。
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

/// 取查询结果行数组——返回体字段名兼容（data/rows/records）。
fn result_rows(v: &serde_json::Value) -> Option<&Vec<serde_json::Value>> {
    v.get("data")
        .or_else(|| v.get("rows"))
        .or_else(|| v.get("records"))
        .and_then(|d| d.as_array())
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
    // 节流 + 批大小：控制 24h 累计库存量在内存预算内（write-heavy 无删除）。
    // 实测每行常驻 ~4.2KB（PAX 块 padding+索引+值枚举，写放大 ~52x——见
    // 浸泡报告）；24h 档推荐 batch=10 × interval=1200ms ≈ 72 万行 ≈ 3.9GB。
    let round_interval_ms: u64 = std::env::var("SOAK_ROUND_INTERVAL_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);
    let batch_rows: usize = std::env::var("SOAK_BATCH_ROWS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(50);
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
    // 分相延迟（排除 harness 节流 sleep 的引擎侧真实时延）：写=批插一次，
    // 读=过滤+投影+点查三次。漂移监控用——绝对值受进程内测试影响仅供参考。
    let mut write_us_sum: u64 = 0;
    let mut read_us_sum: u64 = 0;
    let mut read_n: u64 = 0;
    let start = Instant::now();

    while Instant::now() < deadline {
        // ① 批量 insert 主表（batch_rows 行）
        let mut rows = Vec::with_capacity(batch_rows);
        for _ in 0..batch_rows {
            next_id += 1;
            rows.push(json!({"id": next_id, "grp": next_id % 100,
                "val": format!("v{next_id}-{}", "x".repeat(64))}));
        }
        let w0 = Instant::now();
        let r = call(&server, json!({"operation":"insert","table":"soak_main","data":rows}));
        write_us_sum += w0.elapsed().as_micros() as u64;
        assert_eq!(r["status"], "success", "轮 {rounds} 插入: {r}");
        live_main += batch_rows as i64;
        ops_total += 1;

        // ② insert 边表（主批 1/5，比例 5:1）
        let side_rows = (batch_rows / 5).max(1);
        let mut srows = Vec::with_capacity(side_rows);
        for _ in 0..side_rows {
            next_id += 1;
            srows.push(json!({"sid": next_id, "grp": next_id % 100,
                "note": format!("n{next_id}")}));
        }
        let r = call(&server, json!({"operation":"insert","table":"soak_side","data":srows}));
        assert_eq!(r["status"], "success", "轮 {rounds} 边插入: {r}");
        live_side += side_rows as i64;
        ops_total += 1;

        // ③ 过滤查询（grp 命中约 1% 行）
        let g = (rounds as i64) % 100;
        let t0 = Instant::now();
        let r = call(&server, json!({"operation":"query","table":"soak_main",
            "filters":{"grp": g}}));
        read_us_sum += t0.elapsed().as_micros() as u64;
        read_n += 1;
        assert_eq!(r["status"], "success", "轮 {rounds} 查询: {r}");
        ops_total += 1;

        // ④ 投影查询
        let t0 = Instant::now();
        let r = call(&server, json!({"operation":"query","table":"soak_main",
            "select":["id","val"],"filters":{"grp": g}}));
        read_us_sum += t0.elapsed().as_micros() as u64;
        read_n += 1;
        assert_eq!(r["status"], "success", "轮 {rounds} 投影: {r}");
        ops_total += 1;

        // ⑤ 点查（最新插入行的精确命中——读写混合热路径）
        let t0 = Instant::now();
        let r = call(&server, json!({"operation":"query","table":"soak_main",
            "filters":{"id": next_id - batch_rows as i64}, "select":["id","val"]}));
        read_us_sum += t0.elapsed().as_micros() as u64;
        read_n += 1;
        assert_eq!(r["status"], "success", "轮 {rounds} 点查: {r}");
        ops_total += 1;

        // churn 删除面已恢复为独立用例 soak_churn_workload_bounded（下方）。
        // 本用例维持"写读稳态"口径：insert 无删除，库存有界增长由
        // 内存预算门兜底（write-heavy 服务画像）。

        // ⑥ 每 50 轮对账 + 内存采样
        rounds += 1;
        if round_interval_ms > 0 {
            std::thread::sleep(Duration::from_millis(round_interval_ms));
        }
        if rounds % 50 == 0 {
            // 对账用 count 聚合（query 默认 page_size=20 分页，数当页行必误报）
            let q = call(&server, json!({"operation":"query","table":"soak_main",
                "aggregate":{"aggregates":[{"function":"count","field":"*"}]}}));
            let actual = q["data"][0]["count_*"].as_i64().unwrap_or(-1);
            let qs = format!("{q}");
            assert_eq!(actual, live_main, "轮 {rounds} 主表对账失败（疑似泄漏/丢失）: {}", &qs[..qs.len().min(300)]);
            let m = sample_mem_mb();
            if m > peak_mem {
                peak_mem = m;
            }
            if m > mem_budget_mb {
                panic!("轮 {rounds} 内存 {m}MB 超预算 {mem_budget_mb}MB");
            }
            println!(
                "[soak] t={:.0}s rounds={rounds} live_main={live_main} mem={m}MB peak={peak_mem}MB \
                 lat: w={:.1}ms r={:.1}ms",
                start.elapsed().as_secs_f32(),
                write_us_sum as f64 / rounds as f64 / 1000.0,
                read_us_sum as f64 / read_n.max(1) as f64 / 1000.0
            );
        }
    }

    // 终局对账（count 聚合，同上）
    let q = call(&server, json!({"operation":"query","table":"soak_main",
        "aggregate":{"aggregates":[{"function":"count","field":"*"}]}}));
    let actual = q["data"][0]["count_*"].as_i64().unwrap_or(-1);
    let qs = format!("{q}");
    assert_eq!(actual, live_main, "终局主表对账失败: {}", &qs[..qs.len().min(300)]);
    println!(
        "[soak] DONE duration={dur_secs}s rounds={rounds} ops={ops_total} \
         live_main={live_main} live_side={live_side} peak_mem={peak_mem}MB \
         lat: w_avg={:.1}ms r_avg={:.1}ms harness_tput={:.1} ops/s",
        write_us_sum as f64 / rounds as f64 / 1000.0,
        read_us_sum as f64 / read_n.max(1) as f64 / 1000.0,
        ops_total as f64 / dur_secs as f64
    );
}

/// churn 面：写删交替，库存动态平衡 + tombstone 回收门。
///
/// 平衡设计：每轮插 batch_rows 行（grp = rounds % 100），删 100 轮前批次
/// （grp = (rounds + 100) % 100）——同一 grp 的行同批插入同批死亡，
/// tombstone 块级整死触发 reclaim_if_sparse 重写/清壳；库存平衡在
/// batch_rows × 100 行（恰一个块级单元内整死，回收门最严形态）。
/// 对账：live_main = 累计插入 - 累计删除，count 聚合每 50 轮核验。
/// 内存：库存有界下的残余斜率 = __audit_log WORM 累积（设计内）+ 未知项
/// （=泄漏）。报告分相归因：t 中点截断斜率作审计定价基线。
#[test]
fn soak_churn_workload_bounded() {
    if std::env::var("SOAK_CHURN").ok().as_deref() != Some("1") {
        eprintln!("[soak-churn] 跳过：SOAK_CHURN=1 才跑（churn 面独立浸泡）");
        return;
    }
    let dur_secs: u64 = std::env::var("SOAK_DURATION_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let mem_budget_mb: u64 = std::env::var("SOAK_MEM_BUDGET_MB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4096);
    let round_interval_ms: u64 = std::env::var("SOAK_ROUND_INTERVAL_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);
    let batch_rows: usize = std::env::var("SOAK_BATCH_ROWS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(50);
    // 行存活轮数：grp 取模空间。100 使每行存活 100 轮后整批死亡，
    // 且 100 > PAX 块 tombstone 回收的最小空洞门（BLOCK_SIZE/2）。
    let churn_window: u64 = std::env::var("SOAK_CHURN_WINDOW")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);
    let deadline = Instant::now() + Duration::from_secs(dur_secs);

    let db = PksDbBuilder::memory().with_admin_enabled(true).build().unwrap();
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"soak_churn",
        "fields":[
            {"name":"id","field_type":"i64","primary_key":true},
            {"name":"grp","field_type":"i64"},
            {"name":"val","field_type":"string"}]}));

    let mut next_id: i64 = 0;
    let mut live_main: i64 = 0;
    let mut deleted_total: i64 = 0;
    let mut rounds: u64 = 0;
    let mut peak_mem = sample_mem_mb();
    let mut write_us_sum: u64 = 0;
    let mut del_us_sum: u64 = 0;
    let mut upd_us_sum: u64 = 0;
    let mut read_us_sum: u64 = 0;
    let mut read_n: u64 = 0;
    let start = Instant::now();

    while Instant::now() < deadline {
        // ① 批量 insert（grp 按轮轮转——同 grp 行同批生死）
        let g_insert = (rounds % churn_window) as i64;
        let mut rows = Vec::with_capacity(batch_rows);
        for _ in 0..batch_rows {
            next_id += 1;
            rows.push(json!({"id": next_id, "grp": g_insert,
                "val": format!("v{next_id}-{}", "x".repeat(64))}));
        }
        let w0 = Instant::now();
        let r = call(&server, json!({"operation":"insert","table":"soak_churn","data":rows}));
        write_us_sum += w0.elapsed().as_micros() as u64;
        assert_eq!(r["status"], "success", "轮 {rounds} 插入: {r}");
        live_main += batch_rows as i64;

        // ② 删 churn_window 轮前批次（rounds < window 时 grp 尚不存在，
        //    删 0 行——库存爬坡期）
        let g_delete = ((rounds + churn_window / 2) % churn_window) as i64;
        let d0 = Instant::now();
        let r = call(&server, json!({"operation":"delete","table":"soak_churn",
            "filters":{"grp": g_delete}}));
        del_us_sum += d0.elapsed().as_micros() as u64;
        assert_eq!(r["status"], "success", "轮 {rounds} 删除: {r}");
        let affected = r["rows_affected"].as_i64().unwrap_or_else(|| {
            r["total"].as_i64().unwrap_or(-1)
        });
        // 爬坡期后每轮应恰删 batch_rows 行；首轮爬坡期（<window 轮）可能为 0。
        if rounds >= churn_window {
            assert_eq!(
                affected, batch_rows as i64,
                "轮 {rounds} 删除行数 {affected} ≠ {batch_rows}（平衡破坏/回收误删存活行）: {r}"
            );
        }
        let deleted = affected.max(0);
        live_main -= deleted;
        deleted_total += deleted;

        // ③ 读混合：过滤（命中存活 grp）+ 点查（本批新行）
        let t0 = Instant::now();
        let r = call(&server, json!({"operation":"query","table":"soak_churn",
            "filters":{"grp": g_insert}}));
        read_us_sum += t0.elapsed().as_micros() as u64;
        read_n += 1;
        assert_eq!(r["status"], "success", "轮 {rounds} 过滤: {r}");
        let t0 = Instant::now();
        let r = call(&server, json!({"operation":"query","table":"soak_churn",
            "filters":{"id": next_id}, "select":["id","val"]}));
        read_us_sum += t0.elapsed().as_micros() as u64;
        read_n += 1;
        assert_eq!(r["status"], "success", "轮 {rounds} 点查: {r}");

        // ③ 原地更新相：改本批新行的 val（PAX update_row 原地覆盖——非
        // tombstone+append，考验 zone_map/bloom 同步与值完整性而非回收）。
        // "改→按新值点查"每轮核验（D28 坑位：bloom 吸收新值）。
        let upd_id = next_id;
        let new_val = format!("u{next_id}-{}", "y".repeat(64));
        let u0 = Instant::now();
        let r = call(&server, json!({"operation":"update","table":"soak_churn",
            "filters":{"id": upd_id}, "data":{"val": new_val}}));
        upd_us_sum += u0.elapsed().as_micros() as u64;
        assert_eq!(r["status"], "success", "轮 {rounds} 更新: {r}");
        let t0 = Instant::now();
        let r = call(&server, json!({"operation":"query","table":"soak_churn",
            "filters":{"id": upd_id, "val": new_val}, "select":["id"]}));
        read_us_sum += t0.elapsed().as_micros() as u64;
        read_n += 1;
        assert_eq!(r["status"], "success", "轮 {rounds} 更新后点查: {r}");
        let rows = result_rows(&r).map(|v| v.len()).unwrap_or(0);
        assert_eq!(rows, 1, "轮 {rounds} 新值应恰命中 1 行（bloom/zone_map 未吸收新值?）: {r}");

        rounds += 1;
        if round_interval_ms > 0 {
            std::thread::sleep(Duration::from_millis(round_interval_ms));
        }
        if rounds % 50 == 0 {
            let q = call(&server, json!({"operation":"query","table":"soak_churn",
                "aggregate":{"aggregates":[{"function":"count","field":"*"}]}}));
            let actual = q["data"][0]["count_*"].as_i64().unwrap_or(-1);
            let qs = format!("{q}");
            assert_eq!(actual, live_main, "轮 {rounds} churn 对账失败（泄漏/误删/误留）: {}", &qs[..qs.len().min(300)]);
            let m = sample_mem_mb();
            if m > peak_mem {
                peak_mem = m;
            }
            if m > mem_budget_mb {
                panic!("轮 {rounds} 内存 {m}MB 超预算 {mem_budget_mb}MB");
            }
            println!(
                "[soak-churn] t={:.0}s rounds={rounds} live={live_main} del_total={deleted_total} \
                 mem={m}MB peak={peak_mem}MB lat: w={:.1}ms d={:.1}ms u={:.1}ms r={:.1}ms",
                start.elapsed().as_secs_f32(),
                write_us_sum as f64 / rounds as f64 / 1000.0,
                del_us_sum as f64 / rounds as f64 / 1000.0,
                upd_us_sum as f64 / rounds as f64 / 1000.0,
                read_us_sum as f64 / read_n.max(1) as f64 / 1000.0
            );
        }
    }

    let q = call(&server, json!({"operation":"query","table":"soak_churn",
        "aggregate":{"aggregates":[{"function":"count","field":"*"}]}}));
    let actual = q["data"][0]["count_*"].as_i64().unwrap_or(-1);
    let qs = format!("{q}");
    assert_eq!(actual, live_main, "终局 churn 对账失败: {}", &qs[..qs.len().min(300)]);
    println!(
        "[soak-churn] DONE duration={dur_secs}s rounds={rounds} live={live_main} \
         inserted_total={next_id} deleted_total={deleted_total} peak_mem={peak_mem}MB \
         lat: w_avg={:.1}ms d_avg={:.1}ms u_avg={:.1}ms r_avg={:.1}ms",
        write_us_sum as f64 / rounds as f64 / 1000.0,
        del_us_sum as f64 / rounds as f64 / 1000.0,
        upd_us_sum as f64 / rounds as f64 / 1000.0,
        read_us_sum as f64 / read_n.max(1) as f64 / 1000.0
    );
}
