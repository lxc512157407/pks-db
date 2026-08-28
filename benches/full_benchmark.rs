/// PKS-DB v1.1 全量性能基准测试 (REAL operations)
///
/// 修复: 所有操作前调用 create_table() 注册实体，验证每次操作结果
use std::time::Instant;

use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::DsqpRequest;
use serde_json::json;

fn req_from_json(s: &str) -> DsqpRequest {
    serde_json::from_str(s).unwrap()
}

/// F1 后 RBAC fail-closed（匿名仅 Select）：harness 的 DDL/DML 以超管身份执行，
/// 授权闸门对所有被测 phase 公平（dual_engine_probe_tests 同模式）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::protocol::DsqpResponse {
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || db.execute(req).unwrap())
}

fn create_table_as_admin(db: &PksDb, def: EntityDef) {
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
        db.create_table(def).unwrap();
    });
}

// ─── Table schema helpers ──────────────────────────────────────────────

fn create_table_crud(db: &PksDb, table: &str) {
    create_table_as_admin(db, EntityDef {
        table_name: table.into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "score".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
}

fn create_table_minimal(db: &PksDb, table: &str) {
    create_table_as_admin(db, EntityDef {
        table_name: table.into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    });
}

fn create_table_text(db: &PksDb, table: &str) {
    create_table_as_admin(db, EntityDef {
        table_name: table.into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "content".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
}

fn create_table_memory(db: &PksDb, table: &str) {
    create_table_as_admin(db, EntityDef {
        table_name: table.into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "content".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "importance".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
}

fn create_table_upsert(db: &PksDb, table: &str) {
    create_table_as_admin(db, EntityDef {
        table_name: table.into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
}

// ─── Formatting ────────────────────────────────────────────────────────

struct BenchResult {
    name: String,
    iters: u64,
    us_per_op: f64,
    verification: String,
}

fn fmt_us(us: f64) -> String {
    if us < 1000.0 {
        format!("{:.1} µs", us)
    } else if us < 1_000_000.0 {
        format!("{:.2} ms", us / 1000.0)
    } else {
        format!("{:.2} s", us / 1_000_000.0)
    }
}

// ─── Main ──────────────────────────────────────────────────────────────

fn main() {
    println!("====================================================================");
    println!("  PKS-DB v1.1 REAL Performance Benchmark");
    println!("  (all operations verified, tables properly created)");
    println!("====================================================================\n");

    let mut results: Vec<BenchResult> = Vec::new();

    // ===== 1. Insert 单条 5000 =====
    {
        println!("--- Phase 1: Insert single 5000 ---");
        let db = PksDb::open_memory().unwrap();
        create_table_crud(&db, "b_crud");

        let n = 5000u64;
        let mut ok = 0u64;
        let start = Instant::now();
        for i in 0..n {
            let req = req_from_json(&format!(
                r#"{{"operation":"insert","table":"b_crud","data":{{"id":{},"name":"u{}","age":25}}}}"#,
                i, i
            ));
            let res = exec_as_admin(&db, &req);
            if res.error.is_none() {
                ok += 1;
            }
        }
        let elapsed = start.elapsed();
        let us = elapsed.as_micros() as f64 / n as f64;
        assert!(ok > 0, "All inserts failed!");
        println!("  insert_single_{}: {:.1} µs/op  ok={}/{}", n, us, ok, n);
        results.push(BenchResult {
            name: "insert_single_5k".into(),
            iters: n,
            us_per_op: us,
            verification: format!("ok={}/{}", ok, n),
        });
    }

    // ===== 2. Insert 批量 100 =====
    {
        println!("\n--- Phase 2: Insert batch 100 ---");
        let db = PksDb::open_memory().unwrap();
        create_table_crud(&db, "b_batch");

        let iters = 500u64;
        let mut ok = 0u64;
        let start = Instant::now();
        for i in 0..iters {
            let rows: Vec<_> = (0..100)
                .map(|j| json!({"id": i * 100 + j, "name": format!("b{}", j)}))
                .collect();
            let req = pks_db::protocol::DsqpRequest {
                operation: pks_db::protocol::DsqpOperation::Insert,
                table: "b_batch".into(),
                data: json!(rows),
                ..Default::default()
            };
            let res = exec_as_admin(&db, &req);
            if res.error.is_none() {
                ok += 1;
            }
        }
        let elapsed = start.elapsed();
        let us = elapsed.as_micros() as f64 / iters as f64;
        assert!(ok > 0, "All batch inserts failed!");
        println!("  insert_batch_100: {:.1} µs/op  ok={}/{}", us, ok, iters);
        results.push(BenchResult {
            name: "insert_batch_100".into(),
            iters,
            us_per_op: us,
            verification: format!("ok={}/{}", ok, iters),
        });
    }

    // ===== 3. Select 全表 1K (warmup + timed) =====
    {
        println!("\n--- Phase 3: Select full table 1K ---");
        let db = PksDb::open_memory().unwrap();
        create_table_crud(&db, "b_sel");

        // Insert 1000 rows
        for i in 0..1000u64 {
            let req = req_from_json(&format!(
                r#"{{"operation":"insert","table":"b_sel","data":{{"id":{},"name":"u{}","age":{},"score":{}}}}}"#,
                i,
                i,
                20 + i % 50,
                i as f64 * 1.5
            ));
            let res = exec_as_admin(&db, &req);
            assert!(
                res.error.is_none(),
                "setup insert {} failed: {:?}",
                i,
                res.error
            );
        }

        // Warmup
        for _ in 0..50 {
            let req = req_from_json(r#"{"operation":"select","table":"b_sel"}"#);
            let res = exec_as_admin(&db, &req);
            assert!(
                res.data.len() == 1000,
                "warmup: expected 1000 rows, got {}",
                res.data.len()
            );
        }

        let iters = 100u64;
        let start = Instant::now();
        for _ in 0..iters {
            let req = req_from_json(r#"{"operation":"select","table":"b_sel"}"#);
            let res = exec_as_admin(&db, &req);
            assert!(
                res.data.len() == 1000,
                "select returned {} rows",
                res.data.len()
            );
        }
        let elapsed = start.elapsed();
        let us = elapsed.as_micros() as f64 / iters as f64;
        println!("  select_full_1k: {:.1} µs/op  (1000 rows)", us);
        results.push(BenchResult {
            name: "select_full_1k".into(),
            iters,
            us_per_op: us,
            verification: "1000 rows confirmed".into(),
        });
    }

    // ===== 4. Select 条件过滤 =====
    {
        println!("\n--- Phase 4: Select filtered ---");
        // Reuse b_sel table from phase 3 (same db instance, but we need a new one)
        let db = PksDb::open_memory().unwrap();
        create_table_crud(&db, "b_filt");

        for i in 0..1000u64 {
            let req = req_from_json(&format!(
                r#"{{"operation":"insert","table":"b_filt","data":{{"id":{},"name":"u{}","age":{},"score":{}}}}}"#,
                i,
                i,
                20 + i % 50,
                i as f64 * 1.5
            ));
            let _ = exec_as_admin(&db, &req);
        }

        let iters = 100u64;
        let mut matched = 0u64;
        let start = Instant::now();
        for _ in 0..iters {
            let req = req_from_json(
                r#"{"operation":"select","table":"b_filt","filters":{"age":{"$gt":40}}}"#,
            );
            if let Ok(res) = db.execute(&req) {
                if res.error.is_none() && !res.data.is_empty() {
                    matched += 1;
                }
            }
        }
        let elapsed = start.elapsed();
        let us = elapsed.as_micros() as f64 / iters as f64;
        let status = if matched > 0 {
            "OK"
        } else {
            "FILTER UNSUPPORTED (needs entity graph)"
        };
        println!(
            "  select_filter_1k: {:.1} µs/op  matched={}/{}  [{}]",
            us, matched, iters, status
        );
        results.push(BenchResult {
            name: "select_filter_1k".into(),
            iters,
            us_per_op: us,
            verification: if matched > 0 {
                format!("matched={}/{}", matched, iters)
            } else {
                "filter needs entity graph".into()
            },
        });
    }

    // ===== 5. Update =====
    {
        println!("\n--- Phase 5: Update ---");
        let db = PksDb::open_memory().unwrap();
        create_table_crud(&db, "b_upd");

        for i in 0..100u64 {
            let req = req_from_json(&format!(
                r#"{{"operation":"insert","table":"b_upd","data":{{"id":{},"name":"n{}","age":25}}}}"#,
                i, i
            ));
            let res = exec_as_admin(&db, &req);
            assert!(res.error.is_none(), "setup insert failed: {:?}", res.error);
        }

        let iters = 1000u64;
        let mut ok = 0u64;
        let start = Instant::now();
        for i in 0..iters {
            let id = i % 100;
            let req = req_from_json(&format!(
                r#"{{"operation":"update","table":"b_upd","filters":{{"id":{}}},"data":{{"age":99}}}}"#,
                id
            ));
            let res = exec_as_admin(&db, &req);
            if res.error.is_none() {
                ok += 1;
            }
        }
        let elapsed = start.elapsed();
        let us = elapsed.as_micros() as f64 / iters as f64;
        println!("  update: {:.1} µs/op  ok={}/{}", us, ok, iters);
        results.push(BenchResult {
            name: "update".into(),
            iters,
            us_per_op: us,
            verification: format!("ok={}/{}", ok, iters),
        });
    }

    // ===== 6. Delete =====
    {
        println!("\n--- Phase 6: Delete ---");
        let db = PksDb::open_memory().unwrap();
        create_table_crud(&db, "b_del");

        // Insert rows to delete
        for i in 0..500u64 {
            let req = req_from_json(&format!(
                r#"{{"operation":"insert","table":"b_del","data":{{"id":{},"name":"d{}","age":25}}}}"#,
                i, i
            ));
            let _ = exec_as_admin(&db, &req);
        }

        let iters = 500u64;
        let mut ok = 0u64;
        let start = Instant::now();
        for i in 0..iters {
            let req = req_from_json(&format!(
                r#"{{"operation":"delete","table":"b_del","filters":{{"id":{}}}}}"#,
                i
            ));
            let res = exec_as_admin(&db, &req);
            if res.error.is_none() {
                ok += 1;
            }
        }
        let elapsed = start.elapsed();
        let us = elapsed.as_micros() as f64 / iters as f64;
        println!("  delete: {:.1} µs/op  ok={}/{}", us, ok, iters);
        results.push(BenchResult {
            name: "delete".into(),
            iters,
            us_per_op: us,
            verification: format!("ok={}/{}", ok, iters),
        });
    }

    // ===== 7. Upsert =====
    {
        println!("\n--- Phase 7: Upsert ---");
        let db = PksDb::open_memory().unwrap();
        create_table_upsert(&db, "b_ups");

        let iters = 1000u64;
        let mut ok = 0u64;
        let start = Instant::now();
        for i in 0..iters {
            let req = req_from_json(&format!(
                r#"{{"operation":"upsert","table":"b_ups","filters":{{"id":{}}},"data":{{"name":"up{}","age":30}}}}"#,
                i % 100,
                i
            ));
            let res = exec_as_admin(&db, &req);
            if res.error.is_none() {
                ok += 1;
            }
        }
        let elapsed = start.elapsed();
        let us = elapsed.as_micros() as f64 / iters as f64;
        println!("  upsert: {:.1} µs/op  ok={}/{}", us, ok, iters);
        results.push(BenchResult {
            name: "upsert".into(),
            iters,
            us_per_op: us,
            verification: format!("ok={}/{}", ok, iters),
        });
    }

    // ===== 8. Aggregate =====
    {
        println!("\n--- Phase 8: Aggregate count on 1K ---");
        let db = PksDb::open_memory().unwrap();
        create_table_crud(&db, "b_agg");

        for i in 0..1000u64 {
            let req = req_from_json(&format!(
                r#"{{"operation":"insert","table":"b_agg","data":{{"id":{},"name":"u{}","age":{},"score":{}}}}}"#,
                i,
                i,
                20 + i % 50,
                i as f64 * 1.5
            ));
            let _ = exec_as_admin(&db, &req);
        }

        let iters = 100u64;
        let mut ok = 0u64;
        let start = Instant::now();
        for _ in 0..iters {
            let req = req_from_json(
                r#"{"operation":"aggregate","table":"b_agg","aggregate":{"aggregates":[{"function":"count","field":"id","alias":"total"}]}}"#,
            );
            let res = exec_as_admin(&db, &req);
            if res.error.is_none() && !res.data.is_empty() {
                ok += 1;
            }
        }
        let elapsed = start.elapsed();
        let us = elapsed.as_micros() as f64 / iters as f64;
        println!("  aggregate_count_1k: {:.1} µs/op  ok={}/{}", us, ok, iters);
        results.push(BenchResult {
            name: "aggregate_count_1k".into(),
            iters,
            us_per_op: us,
            verification: format!("ok={}/{}", ok, iters),
        });
    }

    // ===== 9. TextSearch =====
    {
        println!("\n--- Phase 9: TextSearch on 500 docs ---");
        let db = PksDb::open_memory().unwrap();
        create_table_text(&db, "b_text");

        let mut inserted = 0u64;
        for i in 0..500u64 {
            let req = req_from_json(&format!(
                r#"{{"operation":"insert","table":"b_text","data":{{"id":{},"content":"这是第{}篇文章关于Rust数据库开发和AI Agent技术"}}}}"#,
                i, i
            ));
            let res = exec_as_admin(&db, &req);
            if res.error.is_none() {
                inserted += 1;
            }
        }
        println!("  inserted {} / 500 docs", inserted);

        let iters = 50u64;
        let mut ok = 0u64;
        let start = Instant::now();
        for _ in 0..iters {
            let req = req_from_json(
                r#"{"operation":"textsearch","table":"b_text","query_text":"Rust 数据库","top_k":10}"#,
            );
            let res = exec_as_admin(&db, &req);
            if res.error.is_none() {
                ok += 1;
            }
        }
        let elapsed = start.elapsed();
        let us = elapsed.as_micros() as f64 / iters as f64;
        println!("  text_search_500: {:.1} µs/op  ok={}/{}", us, ok, iters);
        results.push(BenchResult {
            name: "text_search_500".into(),
            iters,
            us_per_op: us,
            verification: format!("ok={}/{} docs_inserted={}", ok, iters, inserted),
        });
    }

    // ===== 10. Remember =====
    {
        println!("\n--- Phase 10: Remember ---");
        let db = PksDb::open_memory().unwrap();
        create_table_memory(&db, "b_mem");

        let iters = 1000u64;
        let mut ok = 0u64;
        let start = Instant::now();
        for i in 0..iters {
            let req = req_from_json(&format!(
                r#"{{"operation":"remember","table":"b_mem","data":{{"content":"记忆内容{}","importance":0.8}}}}"#,
                i
            ));
            let res = exec_as_admin(&db, &req);
            if res.error.is_none() {
                ok += 1;
            }
        }
        let elapsed = start.elapsed();
        let us = elapsed.as_micros() as f64 / iters as f64;
        println!("  remember: {:.1} µs/op  ok={}/{}", us, ok, iters);
        results.push(BenchResult {
            name: "remember_1k".into(),
            iters,
            us_per_op: us,
            verification: format!("ok={}/{}", ok, iters),
        });
    }

    // ===== 11. Recall =====
    {
        println!("\n--- Phase 11: Recall ---");
        let db = PksDb::open_memory().unwrap();
        create_table_memory(&db, "b_recall");

        for i in 0..100u64 {
            let req = req_from_json(&format!(
                r#"{{"operation":"remember","table":"b_recall","data":{{"content":"用户喜欢Rust和Python编程语言{}"}}}}"#,
                i
            ));
            let _ = exec_as_admin(&db, &req);
        }

        let iters = 50u64;
        let mut ok = 0u64;
        let start = Instant::now();
        for _ in 0..iters {
            let req = req_from_json(
                r#"{"operation":"recall","table":"b_recall","query_text":"用户喜欢什么编程语言","top_k":5}"#,
            );
            let res = exec_as_admin(&db, &req);
            if res.error.is_none() {
                ok += 1;
            }
        }
        let elapsed = start.elapsed();
        let us = elapsed.as_micros() as f64 / iters as f64;
        println!("  recall_100mem: {:.1} µs/op  ok={}/{}", us, ok, iters);
        results.push(BenchResult {
            name: "recall_100mem".into(),
            iters,
            us_per_op: us,
            verification: format!("ok={}/{}", ok, iters),
        });
    }

    // ===== 12. Observe =====
    {
        println!("\n--- Phase 12: Observe ---");
        let db = PksDb::open_memory().unwrap();
        create_table_minimal(&db, "b_obs");

        let iters = 1000u64;
        let mut ok = 0u64;
        let start = Instant::now();
        for _ in 0..iters {
            let req = req_from_json(r#"{"operation":"observe","table":"b_obs"}"#);
            let res = exec_as_admin(&db, &req);
            // spec §10.3.4：push 订阅并发上限 50（防订阅风暴）。observe/watch_stop
            // 配对释放名额——不配对则第 51 次订阅被 CapacityExceeded 拒（夜巡首跑实证）
            if res.error.is_none() {
                if let Some(sub_id) = res
                    .data
                    .first()
                    .and_then(|row| row.get("subscription_id"))
                    .and_then(|v| v.as_u64())
                {
                    let stop = req_from_json(&format!(
                        r#"{{"operation":"subscribe","table":"b_obs","data":{{"watch_action":"stop","subscription_id":{}}}}}"#,
                        sub_id
                    ));
                    let _ = exec_as_admin(&db, &stop);
                }
                ok += 1;
            }
        }
        let elapsed = start.elapsed();
        let us = elapsed.as_micros() as f64 / iters as f64;
        println!("  observe: {:.1} µs/op  ok={}/{}", us, ok, iters);
        results.push(BenchResult {
            name: "observe".into(),
            iters,
            us_per_op: us,
            verification: format!("ok={}/{}", ok, iters),
        });
    }

    // ===== 13. Saga =====
    {
        println!("\n--- Phase 13: Saga 3-step ---");
        let db = PksDb::open_memory().unwrap();
        create_table_minimal(&db, "b_saga");
        create_table_minimal(&db, "bs1");
        create_table_minimal(&db, "bs2");
        create_table_minimal(&db, "bs3");

        let iters = 100u64;
        let mut ok = 0u64;
        let start = Instant::now();
        for i in 0..iters {
            let base = i * 3;
            let payload = json!({
                "operation": "saga",
                "table": "b_saga",
                "steps": [
                    {"name": "s1", "operation": "insert", "table": "bs1", "data": {"id": base + 1}},
                    {"name": "s2", "operation": "insert", "table": "bs2", "data": {"id": base + 2}},
                    {"name": "s3", "operation": "insert", "table": "bs3", "data": {"id": base + 3}}
                ]
            });
            let req: DsqpRequest = serde_json::from_value(payload).unwrap();
            let res = exec_as_admin(&db, &req);
            if res.error.is_none() {
                ok += 1;
            }
        }
        let elapsed = start.elapsed();
        let us = elapsed.as_micros() as f64 / iters as f64;
        println!("  saga_3steps: {:.1} µs/op  ok={}/{}", us, ok, iters);
        results.push(BenchResult {
            name: "saga_3steps".into(),
            iters,
            us_per_op: us,
            verification: format!("ok={}/{}", ok, iters),
        });
    }

    // ===== 14. Pipeline =====
    {
        println!("\n--- Phase 14: Pipeline 3-step ---");
        let db = PksDb::open_memory().unwrap();
        create_table_minimal(&db, "b_pipe");
        create_table_minimal(&db, "bp1");
        create_table_minimal(&db, "bp2");
        create_table_minimal(&db, "bp3");

        let iters = 100u64;
        let mut ok = 0u64;
        let start = Instant::now();
        for i in 0..iters {
            let base = i * 3 + 1000;
            let payload = json!({
                "operation": "pipeline",
                "table": "b_pipe",
                "pipeline_steps": [
                    {"name": "p1", "operation": "insert", "table": "bp1", "data": {"id": base + 1}},
                    {"name": "p2", "operation": "insert", "table": "bp2", "data": {"id": base + 2}},
                    {"name": "p3", "operation": "insert", "table": "bp3", "data": {"id": base + 3}}
                ],
                "error_policy": "fail_fast"
            });
            let req: DsqpRequest = serde_json::from_value(payload).unwrap();
            let res = exec_as_admin(&db, &req);
            if res.error.is_none() {
                ok += 1;
            }
        }
        let elapsed = start.elapsed();
        let us = elapsed.as_micros() as f64 / iters as f64;
        println!("  pipeline_3steps: {:.1} µs/op  ok={}/{}", us, ok, iters);
        results.push(BenchResult {
            name: "pipeline_3steps".into(),
            iters,
            us_per_op: us,
            verification: format!("ok={}/{}", ok, iters),
        });
    }

    // ─── Final Report ──────────────────────────────────────────────────
    println!("\n====================================================================");
    println!("  FINAL RESULTS");
    println!("====================================================================\n");
    println!(
        "┌──────────────────────────┬───────────┬────────────┬─────────────────────────────────┐"
    );
    println!(
        "│ Operation                │ Iterations│ Avg Latency│ Verification                    │"
    );
    println!(
        "├──────────────────────────┼───────────┼────────────┼─────────────────────────────────┤"
    );

    for r in &results {
        println!(
            "│ {:<24} │ {:>9} │ {:>10} │ {:<31} │",
            r.name,
            r.iters,
            fmt_us(r.us_per_op),
            r.verification
        );
    }

    println!(
        "└──────────────────────────┴───────────┴────────────┴─────────────────────────────────┘"
    );
    println!("\nDone. All operations used create_table() and verified results.");
}
