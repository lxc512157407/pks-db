//! YCSB-core 精简基准（plan41 差距 6 / #23 补充：事务混合负载的第二形态）
//!
//! TPC-C 是"多表转账守恒"形态；YCSB 是"单表 KV 热点读写"形态——两者正交，
//! 覆盖 OLTP 的两大负载族。本文件实现 YCSB-core 的 A/B/C/F 四个经典 workload：
//!
//! - **A（update heavy）**：50/50 read/update——写放大形态
//! - **B（read mostly）**：5/95 update/read——点读形态
//! - **C（read only）**：100 read——纯读形态
//! - **F（read-modify-write）**：100% RMW（读-改-写，事务包裹）——丢失更新探针
//!   （与 occ_lost_update_repro 同族：并发下守恒律违例 = 正确性 bug）
//!
//! 一致性口径（YCSB 官方）：F workload 的 read-modify-write 用
//! field += delta 语义，终态校验 Σ(field) == 初值 + Σ(delta)。
//!
//! 跑法（manual-bench 门控）：
//!   cargo bench --features manual-bench --bench ycsb_lite_bench -- --workload a --ops 5000
//!   cargo bench --features manual-bench --bench ycsb_lite_bench -- --workload f --ops 5000 --threads 4
//!   环境变量 YCSB_WORKLOAD / YCSB_OPS / YCSB_THREADS 可替代 CLI
//!
//! 输出：吞吐（ops/s）+ F workload 守恒律对账（FAIL 非零退出）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use pks_db::auth::{Principal, principal_context::scope_with_auth_sync};
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use rand::Rng;
use serde_json::json;

// ── 配置 ────────────────────────────────────────────────────────────────────

const KEYS: i64 = 10_000; // keyspace 大小（YCSB 标准 1w 起步）
const FIELD_INIT: i64 = 100; // field 初值

struct Args {
    workload: char,
    ops: u64,
    threads: u64,
}

fn arg_or_env(name: &str, env: &str, default: &str) -> String {
    std::env::args()
        .position(|a| a == name)
        .and_then(|i| std::env::args().nth(i + 1))
        .or_else(|| std::env::var(env).ok())
        .unwrap_or_else(|| default.to_string())
}

// ── DSQP helpers（tpcc_lite_bench 同款薄封装） ─────────────────────────────

fn exec(db: &PksDb, req: DsqpRequest) -> Result<Vec<HashMap<String, serde_json::Value>>, String> {
    scope_with_auth_sync(Some(Principal::super_admin("ycsb")), None, || {
        db.execute(&req)
            .map_err(|e| e.to_string())
            .and_then(|resp| {
                if resp.status == "success" {
                    Ok(resp.data)
                } else {
                    Err(resp.error.unwrap_or_else(|| "unknown".into()))
                }
            })
    })
}

fn req(table: &str, op: DsqpOperation, filters: Vec<(&str, serde_json::Value)>, data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.into(),
        filters: filters.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        data,
        ..Default::default()
    }
}

/// 事务包裹的 read-modify-write：begin → read → write(f+delta) → commit。
/// 返回 Ok(delta) 已提交；Err 任意一步失败（已 rollback）。
fn rmw_txn(db: &PksDb, key: i64, delta: i64) -> Result<i64, String> {
    let txn = exec(
        db,
        DsqpRequest {
            operation: DsqpOperation::Begin,
            ..Default::default()
        },
    )?
    .first()
    .and_then(|r| r.get("transaction_id"))
    .and_then(|v| v.as_str())
    .map(String::from)
    .ok_or("no txn id")?;

    let mut with_txn = |mut r: DsqpRequest| {
        r.via.insert("transaction_id".into(), txn.clone());
        r
    };

    let result = (|| -> Result<(), String> {
        let rows = exec(
            db,
            with_txn(req(
                "usertable",
                DsqpOperation::Select,
                vec![("y_id", json!(key))],
                json!({}),
            )),
        )?;
        let f = rows
            .first()
            .and_then(|r| r.get("field0"))
            .and_then(|v| v.as_i64())
            .ok_or("read failed")?;
        exec(
            db,
            with_txn(req(
                "usertable",
                DsqpOperation::Update,
                vec![("y_id", json!(key))],
                json!({ "field0": f + delta }),
            )),
        )?;
        exec(
            db,
            with_txn(DsqpRequest {
                operation: DsqpOperation::Commit,
                ..Default::default()
            }),
        )?;
        Ok(())
    })();

    match result {
        Ok(()) => Ok(delta),
        Err(e) => {
            let _ = exec(
                db,
                with_txn(DsqpRequest {
                    operation: DsqpOperation::Rollback,
                    ..Default::default()
                }),
            );
            Err(e)
        }
    }
}

// ── workload 驱动 ────────────────────────────────────────────────────────────

struct Ledger {
    committed_delta: AtomicU64, // 带符号 delta 累加（as i64 读回）
    committed_ops: AtomicU64,
    failed_ops: AtomicU64,
}

fn run_ops(db: &PksDb, ledger: &Ledger, workload: char, my_ops: u64, seed: u64) {
    let mut rng = <rand::rngs::StdRng as rand::SeedableRng>::seed_from_u64(seed);
    for _ in 0..my_ops {
        let key = rng.gen_range(1..=KEYS);
        match workload {
            // A: 50/50 read/update
            'a' if rng.gen_bool(0.5) => {
                let _ = exec(db, req("usertable", DsqpOperation::Select, vec![("y_id", json!(key))], json!({})));
                ledger.committed_ops.fetch_add(1, Ordering::Relaxed);
            }
            // B: 5/95 update/read
            'b' | 'a' => {
                let is_update = workload == 'a' || rng.gen_bool(0.05);
                if is_update {
                    // 非 RMW 的直接 update：field0 置随机值（YCSB A/B 语义，
                    // 不要求守恒——只有 F workload 走事务 RMW）
                    let _ = exec(db, req("usertable", DsqpOperation::Update, vec![("y_id", json!(key))], json!({"field0": rng.gen_range(0..10000)})));
                } else {
                    let _ = exec(db, req("usertable", DsqpOperation::Select, vec![("y_id", json!(key))], json!({})));
                }
                ledger.committed_ops.fetch_add(1, Ordering::Relaxed);
            }
            // C: 100% read
            'c' => {
                let _ = exec(db, req("usertable", DsqpOperation::Select, vec![("y_id", json!(key))], json!({})));
                ledger.committed_ops.fetch_add(1, Ordering::Relaxed);
            }
            // F: 100% 事务 RMW（守恒律探针）
            'f' => {
                let delta: i64 = if rng.gen_bool(0.5) { 1 } else { -1 };
                match rmw_txn(db, key, delta) {
                    Ok(d) => {
                        ledger.committed_delta.fetch_add(d as u64, Ordering::Relaxed);
                        ledger.committed_ops.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(_) => {
                        ledger.failed_ops.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            _ => unreachable!("workload 门"),
        }
    }
}

fn main() {
    let args = Args {
        workload: arg_or_env("--workload", "YCSB_WORKLOAD", "a").to_lowercase().chars().next().unwrap_or('a'),
        ops: arg_or_env("--ops", "YCSB_OPS", "5000").parse().unwrap_or(5000),
        threads: arg_or_env("--threads", "YCSB_THREADS", "1").parse().unwrap_or(1),
    };
    println!("[ycsb-lite] workload={} ops={} threads={}", args.workload, args.ops, args.threads);

    let db = Arc::new(PksDb::open_memory().expect("open"));
    // 建表 + 种子
    db.create_table(EntityDef {
        table_name: "usertable".into(),
        fields: vec![
            FieldDef { name: "y_id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "field0".into(), field_type: FieldType::I64, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    })
    .expect("create");
    {
        let rows: Vec<serde_json::Value> = (1..=KEYS)
            .map(|k| json!({ "y_id": k, "field0": FIELD_INIT }))
            .collect();
        scope_with_auth_sync(Some(Principal::super_admin("ycsb")), None, || {
            db.execute(&DsqpRequest {
                operation: DsqpOperation::BulkInsert,
                table: "usertable".into(),
                data: serde_json::Value::Array(rows),
                ..Default::default()
            })
            .expect("seed");
        });
    }
    println!("[ycsb-lite] seeded {KEYS} rows field0={FIELD_INIT}");

    let ledger = Arc::new(Ledger {
        committed_delta: AtomicU64::new(0),
        committed_ops: AtomicU64::new(0),
        failed_ops: AtomicU64::new(0),
    });

    let started = Instant::now();
    let mut handles = Vec::new();
    for t in 0..args.threads {
        let db = db.clone();
        let ledger = ledger.clone();
        let my_ops = args.ops / args.threads.max(1);
        let seed = 0xC0FFEE + t * 7919;
        handles.push(std::thread::spawn(move || {
            run_ops(&db, &ledger, args.workload, my_ops, seed);
        }));
    }
    for h in handles {
        h.join().expect("join");
    }
    let elapsed = started.elapsed();

    let ops = ledger.committed_ops.load(Ordering::Relaxed) + ledger.failed_ops.load(Ordering::Relaxed);
    println!(
        "[ycsb-lite] executed={ops} elapsed={:.1}s ops/s={:.0} committed={} failed={}",
        elapsed.as_secs_f64(),
        ops as f64 / elapsed.as_secs_f64(),
        ledger.committed_ops.load(Ordering::Relaxed),
        ledger.failed_ops.load(Ordering::Relaxed),
    );

    // F workload：守恒律终态对账
    if args.workload == 'f' {
        let committed_delta = ledger.committed_delta.load(Ordering::Relaxed) as i64;
        // 终态 Σ(field0)：全表扫描求和
        let rows = exec(
            &db,
            DsqpRequest {
                operation: DsqpOperation::Select,
                table: "usertable".into(),
                ..Default::default()
            },
        )
        .expect("final scan");
        let final_sum: i64 = rows
            .iter()
            .filter_map(|r| r.get("field0").and_then(|v| v.as_i64()))
            .sum();
        let expected = FIELD_INIT * KEYS + committed_delta;
        println!(
            "[ycsb-lite] L-F conservation: init_sum={} final_sum={} committed_delta={} expected={}",
            FIELD_INIT * KEYS, final_sum, committed_delta, expected
        );
        if final_sum == expected {
            println!("[ycsb-lite] conservation law PASS");
        } else {
            println!("[ycsb-lite] CONSERVATION LAW VIOLATED (diff={})", final_sum - expected);
            std::process::exit(1);
        }
    }
}
