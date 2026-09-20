//! 中档 7.7GB 超线性增长的归因探针（DSQP 层 vs 引擎层）
//!
//! 背景：churn 中档（600s/5188 轮/库存恒 2500）内存 755→7703MB 超线性，
//! 读延迟 0.2→1.7ms 稳定上涨。引擎直测 A/B 已证明 update/插删路径零增长，
//! 嫌疑收敛到 DSQP/MCP 层：审计 WORM 的 old_values/new_values 每 op 整批行
//! JSON（delete.rs ~5KB/op）。本探针三组对照：
//!   D 纯引擎（无审计）插删 churn 引擎直测——若无增长则 DSQP 层是唯一嫌疑
//!   E DSQP 同形态（带审计）——重放中档斜率验证
//!   F DSQP 无审计路径——若增长消失则审计坐实
//! SOAK_AUDIT_PROBE=D/E/F，60s 默认。

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::engine::PksDbBuilder;
use pks_db::mcp::server::McpServer;
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;
use pks_storage::pax_backend::PaxBackend;
use serde_json::json;
use std::time::Instant;

fn mem_mb() -> u64 {
    let out = std::process::Command::new("tasklist").args([
        "/FI", &format!("PID eq {}", std::process::id()), "/FO", "CSV", "/NH"]).output();
    match out {
        Ok(o) => {
            let s = String::from_utf8_lossy(&o.stdout);
            for line in s.lines() {
                let cols: Vec<&str> = line.split("\",\"").collect();
                if cols.len() >= 5 {
                    let k: String = cols[4].trim_end_matches('"').chars()
                        .filter(|c| c.is_ascii_digit()).collect();
                    if let Ok(kb) = k.parse::<u64>() { return kb / 1024; }
                }
            }
            0
        }
        Err(_) => 0,
    }
}

#[test]
fn probe_audit_memory_growth() {
    let mode = std::env::var("SOAK_AUDIT_PROBE").unwrap_or_else(|_| "D".into());
    let dur_secs: u64 = std::env::var("SOAK_DURATION_SECS")
        .ok().and_then(|v| v.parse().ok()).unwrap_or(60);
    let deadline = Instant::now() + std::time::Duration::from_secs(dur_secs);
    let start = Instant::now();
    let mut prev_mem = mem_mb();
    let t0 = prev_mem;
    let mut ops: u64 = 0;

    if mode == "D" {
        // 纯引擎：直接 PaxBackend 插删 churn（不经 DSQP/审计）
        let backend = PaxBackend::new();
        use pks_common::entity::{EntityDef, FieldDef, FieldType};
        let entity = EntityDef {
            table_name: "t1".into(),
        cluster_by: None,
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "grp".into(), field_type: FieldType::I64, primary_key: false, ..Default::default() },
                FieldDef { name: "val".into(), field_type: FieldType::String, primary_key: false, ..Default::default() },
            ],
            ..Default::default()
        };
        backend.create_table(&entity).unwrap();
        let mut key: i64 = 0;
        println!("[probe-D] t=0s mem={t0}MB");
        while Instant::now() < deadline {
            let base = key + 1;
            let rows: Vec<(i64, Vec<CompactValue>)> = (0..50i64).map(|i| {
                (base + i, vec![
                    CompactValue::I64(base + i),
                    CompactValue::I64((base + i) % 100),
                    CompactValue::String(format!("v{}-{}", base + i, "x".repeat(64)))])
            }).collect();
            let refs: Vec<(i64, &[CompactValue])> = rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
            backend.insert_many_binary("t1", &refs).unwrap();
            key += 50;
            // 删 100 批前的（grp 轮转，库存平衡 5000）
            let gdel = (ops + 100 / 2) % 100;
            for k in (key - 4950)..key {
                let _ = backend.delete("t1", k);
            }
            ops += 1;
            if ops % 500 == 0 {
                let m = mem_mb();
                let dt = start.elapsed().as_secs_f32();
                println!("[probe-D] t={dt:.0}s ops={ops} mem={m}MB delta={}/500ops",
                    m.saturating_sub(prev_mem));
                prev_mem = m;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    } else {
        // DSQP 路径（带/不带审计）：build + server 与中档 harness 同款
        let db = PksDbBuilder::memory().with_admin_enabled(true).build().unwrap();
        // 归因直读句柄：storage 是 Arc 字段可直接 clone（PksDb 本身无 Clone）
        let storage_handle = std::sync::Arc::clone(&db.storage);
        let server = McpServer::new(db);
        let call = |args: serde_json::Value| -> serde_json::Value {
            let r = scope_with_auth_sync(Some(Principal::super_admin("probe")), None, || {
                server.call_dsqp(&args)
            });
            match r {
                Ok(t) => serde_json::from_str(&t).unwrap_or(json!({"_p": t})),
                Err(e) => json!({"_err": e}),
            }
        };
        let _ = call(json!({"operation":"admin","action":"create_table",
            "table_name":"probe_t",
            "fields":[
                {"name":"id","field_type":"i64","primary_key":true},
                {"name":"grp","field_type":"i64"},
                {"name":"val","field_type":"string"}]}));
        let mut key: i64 = 0;
        println!("[probe-{mode}] t=0s mem={t0}MB");
        while Instant::now() < deadline {
            let g = (ops % 100) as i64;
            let mut rows = Vec::with_capacity(50);
            for _ in 0..50 {
                key += 1;
                rows.push(json!({"id": key, "grp": g, "val": format!("v{key}-{}", "x".repeat(64))}));
            }
            let r = call(json!({"operation":"insert","table":"probe_t","data":rows}));
            assert_eq!(r["status"], "success", "insert: {r}");
            // 删 grp（平衡）+ update 最新行（update 相审计）
            // I 模式跳过 delete（终极对照：insert+update 无 delete）
            if mode != "I" && mode != "J" && mode != "L" {
                let gd = ((ops + 50) % 100) as i64;
                let r = call(json!({"operation":"delete","table":"probe_t","filters":{"grp": gd}}));
                assert_eq!(r["status"], "success", "delete: {r}");
            }
            if mode == "E" || mode == "G" || mode == "J" {
                if mode == "J" {
                    // 二分法：只 insert（无 update/delete）——blocks 涨 = insert 路径
                    // 自身每批成块；不涨 = update/delete/query 之一触发
                } else {
                    let r = call(json!({"operation":"update","table":"probe_t",
                        "filters":{"id": key}, "data":{"val": format!("u{key}-{}", "y".repeat(64))}}));
                    assert_eq!(r["status"], "success", "update: {r}");
                }
            } else if mode == "K" {
                // 二分法 K：insert+delete（无 update）——涨 = delete 路径
            } else if mode == "L" {
                // 二分法 L：insert+query（无 delete/update）——涨 = query 路径
                let gq = (ops % 100) as i64;
                let r = call(json!({"operation":"query","table":"probe_t",
                    "filters":{"grp": gq}}));
                assert_eq!(r["status"], "success", "query: {r}");
            } else if mode == "H" {
                // 分离变量：update 改 grp（i64 小值）而非 val（每轮唯一 72B 字符串）
                // ——若增长消失则真凶 = "唯一字符串值"相关的结构（GSI/bloom/审计 JSON）
                let r = call(json!({"operation":"update","table":"probe_t",
                    "filters":{"id": key}, "data":{"grp": (ops % 100) as i64}}));
                assert_eq!(r["status"], "success", "update: {r}");
            } else if mode == "I" {
                // 终极对照：同 E 但**不删**（insert+update+read，无 delete）
                // ——若增长消失则真凶在 delete+update 组合（bitcask GC 对 tombstone
                // 反复 compact 的写放大），非 update 审计。注意 I 模式库存线性涨
                // （50 行/op），内存增长含真实数据——解读时按 4.2KB/行扣除
                let r = call(json!({"operation":"update","table":"probe_t",
                    "filters":{"id": key}, "data":{"val": format!("u{key}-{}", "y".repeat(64))}}));
                assert_eq!(r["status"], "success", "update: {r}");
            }
            ops += 1;
            if ops % 200 == 0 {
                let m = mem_mb();
                let dt = start.elapsed().as_secs_f32();
                if mode == "G" {
                    // 审计行数与最新一条的序列化大小（归因：审计 WORM 每 op 增量）。
                    // __audit_log 是系统表 DSQP query 可能不可见——改走 admin
                    // list_tables 验证存在性 + 直查 storage（不经 DSQP 门）。
                    let q = call(json!({"operation":"admin","action":"list_tables"}));
                    let tables_str = serde_json::to_string(&q).unwrap_or_default();
                    let has_audit = tables_str.contains("__audit_log");
                    println!("[probe-{mode}] t={dt:.0}s ops={ops} mem={m}MB delta={}/200ops __audit_log_visible={has_audit}",
                        m.saturating_sub(prev_mem));
                } else if mode == "E" || mode == "J" || mode == "K" || mode == "L" {
                    // 归因终局：同打 bitcask 热区 count（水位判定输入）+ pax blocks
                    use pks_common::storage_backend::StorageBackend as _;
                    let pax = storage_handle.as_any()
                        .downcast_ref::<pks_storage::pax_backend::PaxBackend>();
                    let diag = match pax {
                        Some(p) => {
                            let blocks = p.diag_block_counts();
                            let hot = p.diag_bitcask_counts();
                            format!("{}|hot={}", blocks.iter()
                                .map(|(n, b, e)| format!("{n}:{b}b{e}e"))
                                .collect::<Vec<_>>().join(" "), hot)
                        }
                        None => "not-pax".into(),
                    };
                    println!("[probe-{mode}] t={dt:.0}s ops={ops} mem={m}MB delta={}/200ops {diag}",
                        m.saturating_sub(prev_mem));
                } else {
                    println!("[probe-{mode}] t={dt:.0}s ops={ops} mem={m}MB delta={}/200ops",
                        m.saturating_sub(prev_mem));
                }
                prev_mem = m;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    println!("[probe-{mode}] DONE ops={ops} mem {t0}MB -> {}MB", mem_mb());
}
