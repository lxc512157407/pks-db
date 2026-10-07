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
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::time::{Duration, Instant};

/// 浸泡专用内存库（带审计上限）：soak5000_start.ps1 一直设
/// SOAK_AUDIT_MAX_ENTRIES/SOAK_AUDIT_GC_SECS，但此前无任何代码读它们——
/// 审计 __audit_log 无界累积（2026-09-04 v6 归因实锤，probe K 2-4 行/op）。
/// 经 with_audit_config 真正接线：默认上限 5000 条（FIFO 归档 WORM），
/// GC 间隔默认 300s，均可被环境变量覆盖。
/// 2026-09-05 v9 优化：双时钟（gc_check_interval_secs 快速检查水位）+
/// 高低水位滞回（gc_trigger_ratio 提前触发、gc_low_watermark_ratio 删到低水位），
/// 峰值内存 = 触发线 × ~80KB/条（默认 5000×0.8×80KB ≈ 320MB），比 v8/v9
/// 实测峰值 469~714MB 降 30~55%。
fn soak_db() -> pks_db::engine::PksDb {
    let max_entries: u64 = std::env::var("SOAK_AUDIT_MAX_ENTRIES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5000);
    let gc_secs: u64 = std::env::var("SOAK_AUDIT_GC_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let mut audit = pks_db::config::AuditConfig::default();
    audit.max_entries = max_entries;
    audit.gc_interval_secs = gc_secs;
    audit.gc_check_interval_secs = 60; // 双时钟：60s 检查一次水位
    audit.gc_trigger_ratio = 0.8; // 水位到 4000 即提前触发
    audit.gc_low_watermark_ratio = 0.5; // GC 删到 2500（滞回防抖动）
    audit.channel_capacity = 1000; // 在途缓冲 1000 条 × ~80KB ≈ 80MB
    PksDbBuilder::memory()
        .with_admin_enabled(true)
        .with_audit_config(audit)
        .build()
        .unwrap()
}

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

#[ignore = "perf/stress: heavy benchmark test, run manually"]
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

    let db = soak_db();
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
#[ignore = "perf/stress: heavy benchmark test, run manually"]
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
        // 2026-09-26 校准：Multi-Raft 24h 档实测峰值 4312MB（h21，锯齿非
        // 泄漏——h22/23 回落 2957/2455MB），216 万行 + 72 万条 Raft 日志/
        // 分片负载下 4096 过紧（该值承自单机 45 万行口径）。正式档命令已
        // 显式设 6144，此默认值同步校准防裸跑误判。
        .unwrap_or(6144);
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

    let db = soak_db();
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

/// 采样本进程句柄数（Windows tasklist /FO LIST 的 Handles 行）。
/// 事务对象/计时表/文件句柄泄漏会使此值单调上涨——事务面浸泡的
/// 慢性病探针。失败返回 0。
fn sample_handle_count() -> u64 {
    let out = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {}", std::process::id()),
               "/FO", "LIST", "/NH"])
        .output();
    match out {
        Ok(o) => {
            let s = String::from_utf8_lossy(&o.stdout);
            for line in s.lines() {
                if let Some(rest) = line.strip_prefix("Handles:") {
                    return rest.trim().parse().unwrap_or(0);
                }
            }
            0
        }
        Err(_) => 0,
    }
}

/// 事务面直连调用：构造 DsqpRequest（via 携带 transaction_id）走
/// executor `db.execute`。MCP 面 build_request_v2 不透传 via（协议
/// 缺口，见终报告），显式事务暂只有 executor 直连一条路。
fn txn_call(server: &McpServer, op: DsqpOperation, table: &str,
            txn_id: &str, data: serde_json::Value,
            filters: std::collections::HashMap<String, serde_json::Value>,
) -> serde_json::Value {
    let mut via = std::collections::HashMap::new();
    via.insert("transaction_id".to_string(), txn_id.to_string());
    let req = DsqpRequest {
        operation: op,
        table: table.to_string(),
        via,
        data,
        filters,
        ..Default::default()
    };
    let r = scope_with_auth_sync(Some(Principal::super_admin("soak-txn")), None, || {
        server.db().execute(&req)
    });
    match r {
        Ok(resp) => serde_json::to_value(&resp).unwrap_or(json!({"_ser": "resp"})),
        Err(e) => json!({"status": "error", "error": format!("{e}")}),
    }
}

/// 事务面：显式事务生命周期 + 批事务原子性 + 偶发 rollback + 7:2:1 混合读写。
///
/// 与 churn 面（自动提交）互补——覆盖 OCC 工作集缓冲、快照合并、COMMIT
/// 刷盘、ROLLBACK 丢弃等事务专属路径的长期稳态。SOAK_TXN=1 门控。
///
/// 每轮节奏（一"轮"= 一个完整事务生命周期）：
///   ① begin（服务端生成 txn_id）
///   ② 事务内：insert 20 行 + update 1 行 + query 自读（read-your-writes）
///   ③ 每 4 轮做一次跨行 delete（事务内）
///   ④ 85% commit（核验生效）/ 15% rollback（核验全部回退——行数不变）
///   ⑤ 事务外读混合：每轮 3 读 1 写（7:2:1 读写比含事务内读写折算）
///   ⑥ 每 10 轮一次批事务（transaction:{operations[]} 原子性：偶数轮全
///      成功 commit、奇数轮尾插一个必然失败的 op 核验整批回滚）
/// 对账口径：committed_inserts - rolled_back 全不计；rollback 后 count 不变。
/// 偶发泄漏探针：句柄数采样（事务对象/计时表残留会使句柄单调涨）。
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn soak_txn_workload() {
    if std::env::var("SOAK_TXN").ok().as_deref() != Some("1") {
        eprintln!("[soak-txn] 跳过：SOAK_TXN=1 才跑（事务面独立浸泡）");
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
        .unwrap_or(200);
    let deadline = Instant::now() + Duration::from_secs(dur_secs);

    let db = soak_db();
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"soak_txn",
        "fields":[
            {"name":"id","field_type":"i64","primary_key":true},
            {"name":"grp","field_type":"i64"},
            {"name":"val","field_type":"string"}]}));

    let mut next_id: i64 = 0;
    let mut live_rows: i64 = 0; // 期望库存（只计 committed 插入 - committed 删除）
    let mut rounds: u64 = 0;
    let mut commits: u64 = 0;
    let mut rollbacks: u64 = 0;
    let mut batch_txn_ok: u64 = 0;
    let mut batch_txn_aborted: u64 = 0;
    let mut peak_mem = sample_mem_mb();
    let mut txn_us_sum: u64 = 0;   // 整事务生命周期耗时（begin→finish）
    let mut read_us_sum: u64 = 0;
    let mut read_n: u64 = 0;
    let start = Instant::now();

    while Instant::now() < deadline {
        let t_txn = Instant::now();
        // ① begin（executor 直连）
        let r = txn_call(&server, DsqpOperation::Begin, "soak_txn", "", serde_json::Value::Null, Default::default());
        assert_eq!(r["status"], "success", "轮 {rounds} begin: {r}");
        let txn_id = r["data"][0]["transaction_id"].as_str()
            .expect("begin 响应含 transaction_id").to_string();

        // ② 事务内写：20 行插入（缓冲，不落盘）
        let g = (rounds % 50) as i64;
        let mut rows = Vec::with_capacity(20);
        for _ in 0..20 {
            next_id += 1;
            rows.push(json!({"id": next_id, "grp": g,
                "val": format!("t{next_id}-{}", "x".repeat(64))}));
        }
        let r = txn_call(&server, DsqpOperation::Insert, "soak_txn", &txn_id,
            serde_json::Value::Array(rows), Default::default());
        assert_eq!(r["status"], "success", "轮 {rounds} 事务内插: {r}");

        // 事务内改：**已落盘老行**（语义现状：update 匹配源只有存储层，
        // 不合并工作集 pending——read-your-writes 仅 select 面实现
        // （merge_workspace_rows），同事务"先插后改"匹配不到。终报告记
        // 录此产品语义发现）。先点查目标行存活，查不到（老 grp 批已被
        // 事务内删清）则跳过本轮改——updatable 行是性能样本不是对账口径。
        let upd_id: i64 = if rounds >= 50 {
            let old_g = ((rounds + 25) % 50) as i64;
            let q = call(&server, json!({"operation":"query","table":"soak_txn",
                "filters":{"grp": old_g}, "select":["id"]}));
            let empty: Vec<serde_json::Value> = vec![];
            let rows = result_rows(&q).unwrap_or(&empty);
            rows.first()
                .and_then(|r| r["id"].as_i64())
                .unwrap_or(-1)
        } else {
            -1
        };
        if upd_id >= 0 {
            let new_val = format!("U{upd_id}-{}", "z".repeat(64));
            let mut upd_filters = std::collections::HashMap::new();
            upd_filters.insert("id".to_string(), json!(upd_id));
            let r = txn_call(&server, DsqpOperation::Update, "soak_txn", &txn_id,
                json!({"val": new_val}), upd_filters);
            assert_eq!(r["status"], "success", "轮 {rounds} 事务内改: {r}");
        }

        // 事务内自读（read-your-writes：**插入**缓冲行经 merge_workspace_rows
        // 可见——select 面已实现；恒查本批尾行 next_id（必在缓冲中））
        let t0 = Instant::now();
        let mut self_filters = std::collections::HashMap::new();
        self_filters.insert("id".to_string(), json!(next_id));
        let r = txn_call(&server, DsqpOperation::Select, "soak_txn", &txn_id,
            serde_json::Value::Null, self_filters);
        read_us_sum += t0.elapsed().as_micros() as u64;
        read_n += 1;
        assert_eq!(r["status"], "success", "轮 {rounds} 事务内自读: {r}");

        // ③ 每 4 轮跨行删（事务内，删 50 轮前的 grp 批）
        let mut deleted_in_txn: i64 = 0;
        if rounds % 4 == 3 && rounds >= 50 {
            let g_del = ((rounds + 25) % 50) as i64;
            let mut del_filters = std::collections::HashMap::new();
            del_filters.insert("grp".to_string(), json!(g_del));
            let r = txn_call(&server, DsqpOperation::Delete, "soak_txn", &txn_id,
                serde_json::Value::Null, del_filters);
            assert_eq!(r["status"], "success", "轮 {rounds} 事务内删: {r}");
            deleted_in_txn = r["rows_affected"].as_i64()
                .unwrap_or_else(|| r["total"].as_i64().unwrap_or(0));
        }

        // ④ commit（85%）或 rollback（15%）——rollback 须整单回退
        let do_rollback = rounds % 7 == 5;
        if do_rollback {
            let r = txn_call(&server, DsqpOperation::Rollback, "soak_txn", &txn_id,
                serde_json::Value::Null, Default::default());
            assert_eq!(r["status"], "success", "轮 {rounds} rollback: {r}");
            rollbacks += 1;
            // 回退核验：库存不变（插入 20 行与删除皆未生效）
            let t0 = Instant::now();
            let q = call(&server, json!({"operation":"query","table":"soak_txn",
                "filters":{"id": next_id}}));
            read_us_sum += t0.elapsed().as_micros() as u64;
            read_n += 1;
            let qs = format!("{q}");
            let hit = result_rows(&q).map(|v| v.len()).unwrap_or(0);
            assert_eq!(hit, 0, "轮 {rounds} rollback 后已插行仍可见（回退失效）: {}", &qs[..qs.len().min(200)]);
        } else {
            let r = txn_call(&server, DsqpOperation::Commit, "soak_txn", &txn_id,
                serde_json::Value::Null, Default::default());
            assert_eq!(r["status"], "success", "轮 {rounds} commit: {r}");
            commits += 1;
            live_rows += 20 - deleted_in_txn;
        }
        txn_us_sum += t_txn.elapsed().as_micros() as u64;

        // ⑤ 事务外读（混合读写比：每轮 1 次过滤读 + 1 次点读已含自读）
        let t0 = Instant::now();
        let q = call(&server, json!({"operation":"query","table":"soak_txn",
            "filters":{"grp": g}}));
        read_us_sum += t0.elapsed().as_micros() as u64;
        read_n += 1;
        assert_eq!(q["status"], "success", "轮 {rounds} 外读: {q}");

        // ⑥ 每 10 轮 saga 多步事务（transact 默认 mode=saga，steps 形态；
        // Vec<DsqpRequest> 批事务有执行器但无 JSON 入口——语义发现 #3）
        if rounds % 10 == 9 {
            let bid = next_id + 1;
            let mut steps = vec![
                json!({"name":"ins","operation":"insert","table":"soak_txn",
                    "data": {"id": bid, "grp": 99, "val": "saga-ok"}}),
                json!({"name":"ins2","operation":"insert","table":"soak_txn",
                    "data": {"id": bid + 1, "grp": 99, "val": "saga-ok"}}),
            ];
            let abort = rounds % 20 == 19;
            if abort {
                // 尾插必然失败的 step（主键冲突：重复插 bid）→ saga 应
                // 触发补偿。**语义发现 #4**：insert 步骤 capture 不做快照
                // （is_write 仅 update/delete/upsert），失败时 build_
                // compensation_request 无快照无用户补偿 → 空补偿跳过，
                // 已插行残留（KV 不回滚）。核验口径：失败可测 + 残留
                // 可见性记录（不 assert 回退成功——那是未实现的行为）。
                steps.push(json!({"name":"dup","operation":"insert","table":"soak_txn",
                    "data": {"id": bid, "grp": 99, "val": "dup"}}));
            }
            let r = call(&server, json!({"operation":"transact", "steps": steps}));
            next_id += 2;
            if abort {
                assert_ne!(r["status"], "success",
                    "轮 {rounds} saga 应失败（主键冲突）: {r}");
                batch_txn_aborted += 1;
                // 残留核验（发现 #4 口径）：insert 补偿缺失 → **两步都已
                // 顺序落盘**（ins✓ ins2✓ 后 dup 才失败），补偿跳过 → 残留
                // 恰 2 行；计入 live 期望（否则 50 轮对账漂移）
                let q = call(&server, json!({"operation":"query","table":"soak_txn",
                    "filters":{"id": bid}}));
                let hit = result_rows(&q).map(|v| v.len()).unwrap_or(0);
                assert_eq!(hit, 1,
                    "轮 {rounds} saga insert 补偿缺失形态变化（首行应残留）: {q}");
                live_rows += 2; // ins + ins2 均残留
            } else {
                assert_eq!(r["status"], "success", "轮 {rounds} saga: {r}");
                batch_txn_ok += 1;
                live_rows += 2;
            }
        }

        rounds += 1;
        if round_interval_ms > 0 {
            std::thread::sleep(Duration::from_millis(round_interval_ms));
        }
        if rounds % 50 == 0 {
            let q = call(&server, json!({"operation":"query","table":"soak_txn",
                "aggregate":{"aggregates":[{"function":"count","field":"*"}]}}));
            let actual = q["data"][0]["count_*"].as_i64().unwrap_or(-1);
            let qs = format!("{q}");
            assert_eq!(actual, live_rows,
                "轮 {rounds} 事务面对账失败（committed/rolled-back 计数漂移）: {}",
                &qs[..qs.len().min(300)]);
            let m = sample_mem_mb();
            if m > peak_mem { peak_mem = m; }
            if m > mem_budget_mb {
                panic!("轮 {rounds} 内存 {m}MB 超预算 {mem_budget_mb}MB");
            }
            let handles = sample_handle_count();
            println!(
                "[soak-txn] t={:.0}s rounds={rounds} live={live_rows} \
                 c={commits} rb={rollbacks} bt_ok={batch_txn_ok} bt_abt={batch_txn_aborted} \
                 mem={m}MB peak={peak_mem}MB handles={handles} \
                 lat: txn={:.1}ms r={:.1}ms",
                start.elapsed().as_secs_f32(),
                txn_us_sum as f64 / rounds as f64 / 1000.0,
                read_us_sum as f64 / read_n.max(1) as f64 / 1000.0
            );
        }
    }

    let q = call(&server, json!({"operation":"query","table":"soak_txn",
        "aggregate":{"aggregates":[{"function":"count","field":"*"}]}}));
    let actual = q["data"][0]["count_*"].as_i64().unwrap_or(-1);
    let qs = format!("{q}");
    assert_eq!(actual, live_rows, "终局事务面对账失败: {}", &qs[..qs.len().min(300)]);
    println!(
        "[soak-txn] DONE duration={dur_secs}s rounds={rounds} live={live_rows} \
         commits={commits} rollbacks={rollbacks} batch_ok={batch_txn_ok} \
         batch_aborted={batch_txn_aborted} peak_mem={peak_mem}MB \
         lat: txn_avg={:.1}ms r_avg={:.1}ms",
        txn_us_sum as f64 / rounds as f64 / 1000.0,
        read_us_sum as f64 / read_n.max(1) as f64 / 1000.0
    );
}

/// 峰谷流量模型（diurnal pattern）：模拟真实业务潮汐——白天高峰写负载、夜间低谷清理。
///
/// 与平压 soak（写读稳态）和 churn（写删交替）互补——峰谷的独特价值：
/// 1. **强度波动**：batch_size/round_interval 由正弦波驱动，检测"只有高负载才暴露"的泄漏/碎片
/// 2. **谷底清理**：valley 相执行 TTL 风格删除（删 N 轮前批次），验证回收机制在低负载期正常工作
/// 3. **相分离延迟统计**：peak/mid/valley 三相延迟分别累计，检测"高峰退化"（last_peak_lat > 3×first_peak_lat）
///
/// 参数：
/// - SOAK_DIURNAL=1 门控（默认跳过）
/// - SOAK_DURATION_SECS: 时长（默认 300s，CI 友好）
/// - SOAK_DIURNAL_CYCLE_SECS: 周期，默认 60s（5 周期/300s）
/// - SOAK_DIURNAL_BASE_BATCH: 基准批次行数（默认 40）
/// - SOAK_DIURNAL_BASE_SLEEP_MS: 基准休眠 ms（默认 30）
/// - SOAK_DIURNAL_DRIFT_MULT: 峰值延迟漂移容忍倍数（默认 3.0）
///
/// 对账口径：live = inserted - deleted，count 聚合每 30 轮核验。
/// 内存：peak_mem 预算门同其他 soak。
#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn soak_diurnal_peak_valley() {
    if std::env::var("SOAK_DIURNAL").ok().as_deref() != Some("1") {
        eprintln!("[soak-diurnal] 跳过：SOAK_DIURNAL=1 才跑（峰谷流量模型）");
        return;
    }
    let dur_secs: u64 = std::env::var("SOAK_DIURNAL_DURATION_SECS")
        .or_else(|_| std::env::var("SOAK_DURATION_SECS"))
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let mem_budget_mb: u64 = std::env::var("SOAK_DIURNAL_MEM_BUDGET_MB")
        .or_else(|_| std::env::var("SOAK_MEM_BUDGET_MB"))
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4096);
    let cycle_secs: f64 = std::env::var("SOAK_DIURNAL_CYCLE_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60.0);
    let base_batch: usize = std::env::var("SOAK_DIURNAL_BASE_BATCH")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(40);
    let base_sleep_ms: u64 = std::env::var("SOAK_DIURNAL_BASE_SLEEP_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);
    let drift_mult: f64 = std::env::var("SOAK_DIURNAL_DRIFT_MULT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3.0);
    let ttl_rounds: u64 = std::env::var("SOAK_DIURNAL_TTL_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60);

    let deadline = Instant::now() + Duration::from_secs(dur_secs);

    let db = soak_db();
    let server = McpServer::new(db);
    let _ = call(&server, json!({"operation":"admin","action":"create_table",
        "table_name":"soak_diurnal",
        "fields":[
            {"name":"id","field_type":"i64","primary_key":true},
            {"name":"grp","field_type":"i64"},
            {"name":"val","field_type":"string"}]}));

    // grp 取值空间 = ttl_rounds，确保谷底清理时可删历史 grp
    let grp_mod = ttl_rounds as i64;

    let mut next_id: i64 = 0;
    let mut inserted_total: i64 = 0;
    let mut deleted_total: i64 = 0;
    let mut live: i64 = 0;
    let mut rounds: u64 = 0;
    let mut peak_mem = sample_mem_mb();
    let mut write_us_sum: u64 = 0;
    let mut del_us_sum: u64 = 0;
    let mut read_us_sum: u64 = 0;
    let mut read_n: u64 = 0;
    // 相分离延迟统计
    let mut phase_write_us: (u64, u64, u64) = (0, 0, 0); // (peak, mid, valley) write latency sum
    let mut phase_write_n: (u64, u64, u64) = (0, 0, 0);   // (peak, mid, valley) write count
    let mut first_peak_latency: Option<f64> = None;
    let mut last_peak_latency: f64 = 0.0;

    let start = Instant::now();

    while Instant::now() < deadline {
        let elapsed = start.elapsed().as_secs_f64();
        // 强度函数：intensity(t) = 0.15 + 0.85 * (1 - cos(2πt/T))/2 → [0.15, 1.0]
        let norm = (1.0 - (2.0 * std::f64::consts::PI * elapsed / cycle_secs).cos()) / 2.0;
        let intensity = 0.15 + 0.85 * norm;

        // 相划分：peak > 0.75, valley < 0.35, 其余 mid
        let phase = if intensity > 0.75 {
            "peak"
        } else if intensity < 0.35 {
            "valley"
        } else {
            "mid"
        };

        // 动态 batch + interval
        let batch_rows = (base_batch as f64 * intensity).ceil() as usize;
        let sleep_ms = ((base_sleep_ms as f64) / intensity).round() as u64;

        // ① insert（grp = round_id 模 ttl_rounds）
        let g = (rounds % ttl_rounds) as i64;
        let mut rows = Vec::with_capacity(batch_rows);
        for _ in 0..batch_rows {
            next_id += 1;
            rows.push(json!({"id": next_id, "grp": g,
                "val": format!("v{next_id}-{}", "x".repeat(64))}));
        }
        let w0 = Instant::now();
        let r = call(&server, json!({"operation":"insert","table":"soak_diurnal","data":rows}));
        let lat_us = w0.elapsed().as_micros() as u64;
        write_us_sum += lat_us;
        assert_eq!(r["status"], "success", "轮 {rounds} ({phase}) 插入: {r}");
        inserted_total += batch_rows as i64;
        live += batch_rows as i64;

        // 相延迟累计
        match phase {
            "peak" => {
                phase_write_us.0 += lat_us;
                phase_write_n.0 += 1;
                if first_peak_latency.is_none() {
                    first_peak_latency = Some(lat_us as f64 / 1000.0);
                }
                last_peak_latency = lat_us as f64 / 1000.0;
            }
            "mid" => {
                phase_write_us.1 += lat_us;
                phase_write_n.1 += 1;
            }
            _ => { // valley
                phase_write_us.2 += lat_us;
                phase_write_n.2 += 1;
            }
        }

        // ② valley 相执行 TTL 清理：删 ttl_rounds 轮前的 grp
        let mut del_affected = 0i64;
        if phase == "valley" {
            let g_del = ((rounds + ttl_rounds / 2) % ttl_rounds) as i64;
            let d0 = Instant::now();
            let r = call(&server, json!({"operation":"delete","table":"soak_diurnal",
                "filters":{"grp": g_del}}));
            del_us_sum += d0.elapsed().as_micros() as u64;
            assert_eq!(r["status"], "success", "轮 {rounds} valley 删除: {r}");
            del_affected = r["rows_affected"].as_i64()
                .or_else(|| r["total"].as_i64())
                .unwrap_or(0)
                .max(0);
            deleted_total += del_affected;
            live -= del_affected;
        }

        // ③ 读混合
        let t0 = Instant::now();
        let _ = call(&server, json!({"operation":"query","table":"soak_diurnal",
            "filters":{"grp": g}}));
        read_us_sum += t0.elapsed().as_micros() as u64;
        read_n += 1;

        rounds += 1;
        if sleep_ms > 0 {
            std::thread::sleep(Duration::from_millis(sleep_ms));
        }

        // 每 30 轮对账 + 内存采样
        if rounds % 30 == 0 {
            let q = call(&server, json!({"operation":"query","table":"soak_diurnal",
                "aggregate":{"aggregates":[{"function":"count","field":"*"}]}}));
            let actual = q["data"][0]["count_*"].as_i64().unwrap_or(-1);
            let qs = format!("{q}");
            assert_eq!(actual, live, "轮 {rounds} diurnal 对账失败（疑似泄漏/丢失）: {}", &qs[..qs.len().min(300)]);
            let m = sample_mem_mb();
            if m > peak_mem {
                peak_mem = m;
            }
            if m > mem_budget_mb {
                panic!("轮 {rounds} 内存 {m}MB 超预算 {mem_budget_mb}MB");
            }

            // 计算各相平均延迟
            let peak_lat = if phase_write_n.0 > 0 { phase_write_us.0 as f64 / phase_write_n.0 as f64 / 1000.0 } else { 0.0 };
            let mid_lat = if phase_write_n.1 > 0 { phase_write_us.1 as f64 / phase_write_n.1 as f64 / 1000.0 } else { 0.0 };
            let valley_lat = if phase_write_n.2 > 0 { phase_write_us.2 as f64 / phase_write_n.2 as f64 / 1000.0 } else { 0.0 };
            println!(
                "[soak-diurnal] t={:.0}s rounds={rounds} i={:.2} phase={} live={} ins={} del={} \
                 mem={}MB peak={}MB lat: w={:.1}ms d={:.1}ms r={:.1}ms \
                 phase_lat: peak={:.1}ms mid={:.1}ms valley={:.1}ms",
                elapsed, intensity, phase, live, inserted_total, deleted_total,
                m, peak_mem,
                write_us_sum as f64 / rounds as f64 / 1000.0,
                del_us_sum as f64 / rounds.max(1) as f64 / 1000.0,
                read_us_sum as f64 / read_n.max(1) as f64 / 1000.0,
                peak_lat, mid_lat, valley_lat
            );
        }
    }

    // 终局对账
    let q = call(&server, json!({"operation":"query","table":"soak_diurnal",
        "aggregate":{"aggregates":[{"function":"count","field":"*"}]}}));
    let actual = q["data"][0]["count_*"].as_i64().unwrap_or(-1);
    let qs = format!("{q}");
    assert_eq!(actual, live, "终局 diurnal 对账失败: {}", &qs[..qs.len().min(300)]);

    // 峰值延迟漂移检测
    let first_peak = first_peak_latency.unwrap_or(0.0);
    let drift_ratio = if first_peak > 0.0 {
        last_peak_latency / first_peak
    } else {
        1.0
    };
    if drift_ratio > drift_mult {
        panic!(
            "峰值延迟漂移超限：首峰 {:.1}ms → 末峰 {:.1}ms（倍数 {:.1} > {}）",
            first_peak, last_peak_latency, drift_ratio, drift_mult
        );
    }

    // 各相平均延迟
    let peak_lat = if phase_write_n.0 > 0 { phase_write_us.0 as f64 / phase_write_n.0 as f64 / 1000.0 } else { 0.0 };
    let mid_lat = if phase_write_n.1 > 0 { phase_write_us.1 as f64 / phase_write_n.1 as f64 / 1000.0 } else { 0.0 };
    let valley_lat = if phase_write_n.2 > 0 { phase_write_us.2 as f64 / phase_write_n.2 as f64 / 1000.0 } else { 0.0 };

    println!(
        "[soak-diurnal] DONE duration={}s rounds={} ins={} del={} live={} \
         peak_mem={}MB drift={:.1}x first_peak={:.1}ms last_peak={:.1}ms \
         phase_lat: peak={:.1}ms mid={:.1}ms valley={:.1}ms",
        dur_secs, rounds, inserted_total, deleted_total, live, peak_mem,
        drift_ratio, first_peak, last_peak_latency,
        peak_lat, mid_lat, valley_lat
    );
}

// ════════════════════════════════════════════════════════════════════════════
// plan50 Task 2.1：Multi-Raft 拓扑浸泡（3 shards × 3 nodes = 9 节点逻辑集群）
//
// 与上面单机嵌入式 soak 的分界：本用例浸泡的是**复制面**——每 shard 一个
// 独立 Raft 组（ReplicationCoordinator::with_persistence_for_shard，Multi-Raft
// 原生接口），3 组 × 3 节点共 9 个 coordinator + 9 个 gRPC server（真 TCP
// loopback）+ 9 个独立 PaxBackend 数据目录。three_node_cluster_tests 的
// make_node 模式（进程内节点 + 端口段隔离）在浸泡场景的复用。
//
// 门控：`distributed` feature（根包对该依赖是 feature 门控，默认编译面不引
// 集群基建）+ `#[ignore]`（显式选跑：正式浸泡 24h，验证模式默认 60s）。
//
// 运行（验证模式 60s）：
//   cargo test --features distributed --test soak_tests soak_multi_raft -- --ignored --nocapture
// 运行（24h 正式档，台账推荐参数）：
//   SOAK_DURATION_SECS=86400 SOAK_MEM_BUDGET_MB=4096 SOAK_ROUND_INTERVAL_MS=1200 \
//   SOAK_BATCH_ROWS=10 cargo test --features distributed --test soak_tests soak_multi_raft -- --ignored --nocapture
//
// 判定门（终局断言）：①分片守恒——各 shard Leader 库存 == 落盘预期（零丢失
// 零多写）；②可用率 ≥ 99.9%（replicate 成功 op 数 / 总 op 数）；③峰值 RSS
// ≤ SOAK_MEM_BUDGET_MB。跨片读 = 每 100 轮 Σ 各 shard count 对账全集群。
// ════════════════════════════════════════════════════════════════════════════
#[cfg(feature = "distributed")]
mod multi_raft_soak {
    use std::net::SocketAddr;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use pks_distributed::distributed::hlc::HlcClock;
    use pks_distributed::distributed::replication::ReplicationCoordinator;
    use pks_distributed::distributed::shard_router::ShardId;
    use pks_distributed::distributed::state_machine::PksDbStateMachine;
    use pks_distributed::distributed::transport::{
        ReplicationTransport, RequestVoteRequest,
    };
    use pks_distributed::distributed::types::{AckLevel, ClusterConfig, NodeAddr, NodeId};
    use pks_distributed::grpc_transport::{CoordinatorRpcHandler, GrpcTransport, RaftGrpcServer};
    use pks_distributed::storage::pks_backend::StorageBackend;

    const SHARDS: usize = 3; // 每 shard 3 节点 → 9 节点逻辑集群
    const NODES_PER_SHARD: usize = 3;
    /// 端口基址：node_id（0..9）→ 25000 + id*4；gRPC server 监听 rpc+1
    /// （three_node_cluster_tests 用 19401 段，25000 段无冲突）。
    const PORT_BASE: u16 = 25000;
    const TABLE: &str = "soak_mr";

    struct ServerHandle {
        stop: Arc<std::sync::atomic::AtomicBool>,
        join: Option<std::thread::JoinHandle<()>>,
    }

    impl ServerHandle {
        fn spawn(server: RaftGrpcServer) -> Self {
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop_clone = stop.clone();
            let join = std::thread::spawn(move || {
                let rt = tokio::runtime::Runtime::new().expect("server rt");
                rt.block_on(async move {
                    tokio::select! {
                        _ = server.serve() => {},
                        _ = async {
                            while !stop_clone.load(Ordering::Relaxed) {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        } => {}
                    }
                });
            });
            std::thread::sleep(Duration::from_millis(200));
            Self { stop, join: Some(join) }
        }

        fn shutdown(mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }

    /// 浸泡节点：一个 shard 组内的一个成员（coordinator + 真 PaxBackend + server）。
    /// 复用 three_node_cluster_tests 的 make_node_real 模式，差异：
    /// ①coordinator 用 with_persistence_for_shard（Multi-Raft 原生接口）；
    /// ②数据面 = 真 PaxBackend 独立目录（浸泡读对账走 count()）；
    /// ③node_id 在全集群唯一（0..9），Raft 组内身份仍为 1..3（组内寻址）。
    struct SoakNode {
        /// 组内 Raft 身份（1..3），选举/寻址用
        raft_id: u64,
        coordinator: Arc<ReplicationCoordinator>,
        storage: Arc<pks_storage::pax_backend::PaxBackend>,
        transport: Arc<dyn ReplicationTransport>,
        _server: ServerHandle,
    }

    fn make_soak_node(
        shard: usize,
        raft_id: u64,
        global_id: usize,
        data_dir: &Path,
        log_dir: &Path,
    ) -> SoakNode {
        // 组内三成员地址：raft_id 1..3 → 端口 = PORT_BASE + (shard*3 + (raft_id-1))*4
        let addrs = (1..=NODES_PER_SHARD as u64)
            .map(|rid| NodeAddr {
                id: NodeId::new(rid),
                rpc_addr: format!(
                    "127.0.0.1:{}",
                    PORT_BASE + ((shard * 3 + (rid as usize - 1)) * 4) as u16
                )
                .parse()
                .unwrap(),
                internal_addr: None,
                rack_id: None,
            })
            .collect();
        let config = ClusterConfig::three_node(raft_id, addrs);

        let storage = Arc::new(
            pks_storage::pax_backend::PaxBackend::open_path(data_dir).expect("PaxBackend open"),
        );
        let sm = Arc::new(PksDbStateMachine::new(storage.clone()));
        let hlc = Arc::new(HlcClock::new(NodeId::new(global_id as u64 + 1)));
        let transport: Arc<dyn ReplicationTransport> =
            Arc::new(GrpcTransport::new(&config));

        let log_store =
            pks_distributed::raft_log::RaftLogStore::open_for_shard(
                log_dir,
                ShardId::new(shard as u32),
            )
            .expect("raft log store");
        let state_store =
            pks_distributed::raft_log::RaftStateStore::open_for_shard(
                log_dir,
                ShardId::new(shard as u32),
            )
            .expect("raft state store");
        let coordinator = Arc::new(ReplicationCoordinator::with_persistence_for_shard(
            ShardId::new(shard as u32),
            config,
            transport.clone(),
            sm,
            hlc,
            Some(log_store),
            Some(state_store),
        ));

        let handler = Arc::new(CoordinatorRpcHandler::new(coordinator.clone()));
        let listen_addr: SocketAddr = format!(
            "127.0.0.1:{}",
            PORT_BASE + ((shard * 3 + (raft_id as usize - 1)) * 4 + 1) as u16
        )
        .parse()
        .unwrap();
        let server = RaftGrpcServer::new(handler, listen_addr);
        SoakNode {
            raft_id,
            coordinator,
            storage,
            transport,
            _server: ServerHandle::spawn(server),
        }
    }

    fn make_entry(index: u64, shard: usize, key: i64) -> pks_common::wal::WalEntry {
        // 真引擎语义（three_node 场景 6）：DML 条目 data = encode_compact_values
        // 载荷（vec![] 会让 apply 落空——浸泡首版实跑抓到的真坑）
        let data = pks_distributed::storage::binary_codec::decoding::encode_compact_values(&[
            pks_distributed::storage::pks_backend::CompactValue::I64(key),
        ]);
        pks_common::wal::WalEntry::new(
            pks_common::wal::WalLsn(index),
            pks_common::wal::TxnId(0),
            pks_common::wal::WalLsn(0),
            pks_common::wal::WalOpType::Insert,
            format!("{TABLE}_s{shard}"),
            key,
            data,
        )
    }

    /// 显式建表条目（真 PaxBackend 无隐式建表——CreateTable WalEntry 经 Raft
    /// 复制后各节点 apply 建表；缺它 = 后续 Insert 全部 apply 落空）。
    fn make_ddl(index: u64, shard: usize) -> pks_common::wal::WalEntry {
        let table = format!("{TABLE}_s{shard}");
        let entity = pks_common::entity::entity_def::EntityDef {
            table_name: table.clone(),
            fields: vec![pks_common::entity::field::FieldDef {
                name: "v".into(),
                field_type: pks_common::entity::field::FieldType::I64,
                ..Default::default()
            }],
            ..Default::default()
        };
        pks_common::wal::WalEntry::new(
            pks_common::wal::WalLsn(index),
            pks_common::wal::TxnId(0),
            pks_common::wal::WalLsn(0),
            pks_common::wal::WalOpType::CreateTable,
            table,
            0,
            serde_json::to_vec(&entity).expect("EntityDef 序列化"),
        )
    }

    /// 进程工作集采样（MB）——与上方单机 soak 的 sample_mem_mb 同口径。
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
    #[ignore = "浸泡用例：显式选跑（验证模式默认 60s，正式档 SOAK_DURATION_SECS=86400）"]
    fn soak_multi_raft() {
        let dur_secs: u64 = std::env::var("SOAK_DURATION_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(60);
        let mem_budget_mb: u64 = std::env::var("SOAK_MEM_BUDGET_MB")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(4096);
        let interval_ms: u64 = std::env::var("SOAK_ROUND_INTERVAL_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1200);
        let batch_rows: usize = std::env::var("SOAK_BATCH_ROWS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(10);

        let root = tempfile::tempdir().expect("soak root tmpdir");
        let log_root = tempfile::tempdir().expect("raft log tmpdir");

        // ── 拓扑搭建：3 shard × 3 node，9 server 顺序起（每台 200ms 稳定窗）──
        let mut shards: Vec<Vec<SoakNode>> = Vec::with_capacity(SHARDS);
        for s in 0..SHARDS {
            let mut nodes = Vec::with_capacity(NODES_PER_SHARD);
            for rid in 1..=NODES_PER_SHARD as u64 {
                let global = s * 3 + (rid as usize - 1);
                let data_dir = root.path().join(format!("d_s{s}_n{rid}"));
                let node = make_soak_node(
                    s,
                    rid,
                    global,
                    &data_dir,
                    log_root.path(),
                );
                nodes.push(node);
            }
            shards.push(nodes);
        }

        // ── 选举 + 建表：每 shard 组内 raft_id=1 拉票后 become_leader（three_node
        // 先例），随后经 Raft 复制 CreateTable DDL（真引擎显式建表，index 1）──
        for (s, nodes) in shards.iter().enumerate() {
            let leader = &nodes[0];
            for peer in &nodes[1..] {
                let resp = leader
                    .transport
                    .request_vote(
                        NodeId::new(peer.raft_id),
                        RequestVoteRequest {
                            shard_id: s as u32,
                            term: 1,
                            candidate_id: NodeId::new(leader.raft_id),
                            last_log_index: 0,
                            last_log_term: 0,
                            pre_vote: false,
                        },
                    )
                    .expect("RequestVote 应送达");
                assert!(resp.vote_granted, "shard {s} 拉票失败");
            }
            leader.coordinator.become_leader(1);
            leader
                .coordinator
                .replicate_batch(vec![make_ddl(1, s)], AckLevel::Majority)
                .unwrap_or_else(|e| panic!("shard {s} CreateTable 复制失败: {e}"));
            let _ = leader.coordinator.send_heartbeat();
        }
        // apply 是异步的（commit 推进后经心跳传播）——DDL 落地稳定窗
        std::thread::sleep(Duration::from_millis(600));

        // ── 浸泡主循环：每轮每 shard 批量写（Majority ack）+ 心跳追平 follower ──
        let start = Instant::now();
        let mut round: u64 = 0;
        let mut next_index = vec![2u64; SHARDS]; // Figure-8 noop 占 index 1
        let mut written = vec![0i64; SHARDS]; // 各 shard 已落盘 key 数（预期值）
        let mut ok_ops: u64 = 0;
        let mut total_ops: u64 = 0;
        let mut peak_mem: u64 = 0;
        let baseline_mem = sample_mem_mb();
        let mut audit_checks: u32 = 0;

        while start.elapsed().as_secs() < dur_secs {
            round += 1;
            for (s, nodes) in shards.iter().enumerate() {
                let leader = &nodes[0];
                let entries: Vec<pks_common::wal::WalEntry> = (0..batch_rows as u64)
                    .map(|i| {
                        let idx = next_index[s] + i;
                        // 分片隔离键空间：shard 号占高位，轮内序号占低位
                        let key =
                            ((s as i64 + 1) * 1_000_000_000) + written[s] + i as i64 + 1;
                        make_entry(idx, s, key)
                    })
                    .collect();
                total_ops += 1;
                match leader
                    .coordinator
                    .replicate_batch(entries, AckLevel::Majority)
                {
                    Ok(_) => {
                        ok_ops += 1;
                        next_index[s] += batch_rows as u64;
                        written[s] += batch_rows as i64;
                    }
                    Err(e) => {
                        // 浸泡语义：失败计入可用率，不中止（重选/超时属预期故障面）。
                        // 诊断：Err 时 Leader 本地可能已 apply（apply 先于 majority
                        // 判定执行）——打出关键量，用于守恒差异归因
                        eprintln!(
                            "[soak-multi-raft][REPL-ERR] round={round} shard={s} \
                             next_index={} written={} err={e}",
                            next_index[s], written[s]
                        );
                    }
                }
                let _ = leader.coordinator.send_heartbeat();
            }

            // 跨片读对账：每 100 轮逐 shard 守恒检查（跨片查询 = Σ 各 shard
            // Leader 对本 shard 表的 count，与该 shard 落盘预期逐一核对）。
            // 收敛轮询（apply 异步于 commit 的正常追平窗）+ 诊断输出。
            // ⚠️ 2026-09-25 BATCH-46 发现：首轮 24h 跑 round 200/700 失败的
            // 真根因是 bitcask scan_direct_foreach 静默跳过导致的 **scan 视图
            // 丢行**（产品缺陷，回归锚点 tests/pax_direct_write_diff.rs），
            // 非采样竞态——缺陷修复前本对账会继续失败，属预期（RED 锚点）。
            if round % 100 == 0 {
                for (s, nodes) in shards.iter().enumerate() {
                    let table = format!("{TABLE}_s{s}");
                    let deadline = Instant::now() + Duration::from_secs(5);
                    loop {
                        let _ = nodes[0].coordinator.send_heartbeat();
                        let actual = nodes[0].storage.count(&table).unwrap_or(0) as i64;
                        if actual >= written[s] || Instant::now() >= deadline {
                            if actual != written[s] {
                                // 诊断：count 与预期不符时打出三视图定位缺失边界
                                let ci = nodes[0].coordinator.commit_index();
                                let keys = nodes[0]
                                    .storage
                                    .scan_raw(&table)
                                    .map(|rows| {
                                        let mut ks: Vec<i64> =
                                            rows.iter().map(|(k, _)| *k).collect();
                                        ks.sort_unstable();
                                        (ks.len(), ks.first().copied(), ks.last().copied())
                                    })
                                    .unwrap_or((0, None, None));
                                eprintln!(
                                    "[soak-multi-raft][AUDIT-DIAG] round={round} shard={s} \
                                     count={actual} expected={} commit_index={ci} \
                                     scan=({}.0, min={:?}, max={:?})",
                                    written[s], keys.0, keys.1, keys.2
                                );
                                // 找出具体缺失的 key（期望连续区间内不在 scan 集的）
                                if let Ok(rows) = nodes[0].storage.scan_raw(&table) {
                                    let present: std::collections::HashSet<i64> =
                                        rows.iter().map(|(k, _)| *k).collect();
                                    let base = (s as i64 + 1) * 1_000_000_000;
                                    let missing: Vec<i64> = (1..=written[s])
                                        .map(|i| base + i)
                                        .filter(|k| !present.contains(k))
                                        .collect();
                                    eprintln!(
                                        "[soak-multi-raft][MISSING-KEYS] shard={s} \
                                         count={} missing={:?} (前 20)",
                                        missing.len(),
                                        &missing[..missing.len().min(20)]
                                    );
                                }
                            }
                            audit_checks += 1;
                            assert_eq!(
                                actual, written[s],
                                "round {round} shard {s} 守恒失败（5s 收敛窗后）：实际 {actual} != 预期 {}",
                                written[s]
                            );
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            }

            // 监控：每 30 轮采样 RSS（峰值入账；终局断言）
            if round % 30 == 0 {
                let m = sample_mem_mb();
                if m > peak_mem {
                    peak_mem = m;
                }
                let commit = shards
                    .iter()
                    .map(|ns| ns[0].coordinator.commit_index().to_string())
                    .collect::<Vec<_>>()
                    .join(",");
                println!(
                    "[soak-multi-raft] t={}s round={} mem={}MB commit=[{}] written={:?}",
                    start.elapsed().as_secs(),
                    round,
                    m,
                    commit,
                    written
                );
            }

            // 轮间隔节流
            let elapsed = start.elapsed();
            let target = Duration::from_millis(round * interval_ms);
            if target > elapsed {
                std::thread::sleep(target - elapsed);
            }
        }

        // ── 终局对账：收敛轮询（与周期审计同语义——apply 异步于 commit，
        // 至多 10s 追平窗；超时未收敛才是真失败）──
        for (s, nodes) in shards.iter().enumerate() {
            let table = format!("{TABLE}_s{s}");
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let _ = nodes[0].coordinator.send_heartbeat();
                let actual = nodes[0].storage.count(&table).unwrap_or(0) as i64;
                if actual >= written[s] || Instant::now() >= deadline {
                    assert_eq!(
                        actual, written[s],
                        "shard {s} 终局守恒失败（10s 收敛窗后）：实际 {actual} != 预期 {}",
                        written[s]
                    );
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        // ── 判定门 ──
        let availability = ok_ops as f64 / total_ops.max(1) as f64;
        assert!(
            availability >= 0.999,
            "可用率 {availability:.5} < 99.9%（ok={ok_ops}/{total_ops}）"
        );
        assert!(
            peak_mem <= mem_budget_mb,
            "峰值 RSS {peak_mem}MB 超预算 {mem_budget_mb}MB"
        );

        println!(
            "==== SOAK MULTI-RAFT SUMMARY ====\n\
             duration={}s rounds={} shards={SHARDS}x{NODES_PER_SHARD}\n\
             written={:?} (total {})\n\
             availability={:.5}% (ok={}/{} shard-rounds) audit_checks={} (all passed)\n\
             mem: baseline={}MB peak={}MB budget={}MB\n\
             verdict: PASS",
            dur_secs, round, written, written.iter().sum::<i64>(),
            availability * 100.0, ok_ops, total_ops, audit_checks,
            baseline_mem, peak_mem, mem_budget_mb,
        );

        // ── 拆链：server 反向关闭，tempdir 随作用域清理 ──
        for mut nodes in shards {
            for n in nodes.drain(..) {
                n._server.shutdown();
            }
        }
        let _ = root; let _ = log_root;
    }
}
