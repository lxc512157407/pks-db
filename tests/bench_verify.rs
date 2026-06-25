#![allow(clippy::cognitive_complexity)]
//! Benchmark Verification Test
//!
//! Reproduces every operation from full_benchmark.rs but CHECKS results
//! instead of discarding them with `let _ = ...`.
//!
//! CRITICAL FINDING (Phase 1): The original benchmark NEVER calls create_table().
//! ALL operations return TableNotFound. The `let _ = db.execute(&req)` silently
//! discards every error, so the benchmark was measuring the cost of:
//!   1. Parsing a JSON request
//!   2. Looking up a non-existent table
//!   3. Returning Err(TableNotFound)
//!      This explains the impossibly fast timings (0.3 µs for scanning 1000 rows, etc.)
//!
//! Phase 2: This test creates tables properly and measures REAL operation timings.

use std::time::Instant;

use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::DsqpRequest;
use serde_json::json;

fn req_from_json(s: &str) -> DsqpRequest {
    serde_json::from_str(s).unwrap()
}

// ─── helpers ───────────────────────────────────────────────────────────

macro_rules! section {
    ($name:expr_2021) => {
        println!("\n============================================================\n  {}\n============================================================", $name);
    };
}

macro_rules! report {
    ($label:expr_2021, $elapsed:expr_2021, $rows:expr_2021, $total:expr_2021) => {
        println!(
            "  {:<30} {:>8.1} us   rows={:<6} total={:?}",
            $label,
            $elapsed.as_secs_f64() * 1_000_000.0,
            $rows,
            $total,
        );
    };
}

/// Create a simple table with id (I64 PK), name (String), age (I64), score (F64)
fn create_table_crud(db: &PksDb, table: &str) {
    db.create_table(EntityDef {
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
    })
    .unwrap();
}

fn create_table_minimal(db: &PksDb, table: &str) {
    db.create_table(EntityDef {
        table_name: table.into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
}

fn create_table_text(db: &PksDb, table: &str) {
    db.create_table(EntityDef {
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
    })
    .unwrap();
}

fn create_table_memory(db: &PksDb, table: &str) {
    db.create_table(EntityDef {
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
    })
    .unwrap();
}

fn create_table_upsert(db: &PksDb, table: &str) {
    db.create_table(EntityDef {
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
    })
    .unwrap();
}

// ─── Phase 1: Reproduce the EXACT benchmark pattern (no create_table) ──

#[test]
fn verify_benchmark_without_create_table() {
    section!("PHASE 1: Reproduce benchmark (NO create_table)");
    let db = PksDb::open_memory().unwrap();

    println!("\n  === This is exactly what full_benchmark.rs does ===\n");

    // Insert 1000 rows (same as benchmark section 3)
    let mut insert_errors = 0u64;
    let mut insert_ok = 0u64;
    for i in 0..1000u64 {
        let req = req_from_json(&format!(
            r#"{{"operation":"insert","table":"b_sel","data":{{"id":{},"name":"u{}","age":{},"score":{}}}}}"#,
            i,
            i,
            20 + i % 50,
            i as f64 * 1.5
        ));
        match db.execute(&req) {
            Ok(res) => {
                if res.error.is_some() {
                    insert_errors += 1;
                } else {
                    insert_ok += 1;
                }
            }
            Err(_) => insert_errors += 1,
        }
    }
    println!(
        "  INSERT (no table): ok={} errors={}",
        insert_ok, insert_errors
    );

    // Select (same as benchmark section 3)
    let req = req_from_json(r#"{"operation":"select","table":"b_sel"}"#);
    let start = Instant::now();
    let res = db.execute(&req);
    let elapsed = start.elapsed();
    println!("  SELECT (no table): {:?}  result={:?}", elapsed, res);

    // TextSearch (same as benchmark section 9)
    let req = req_from_json(
        r#"{"operation":"textsearch","table":"b_text","query_text":"Rust 数据库","top_k":10}"#,
    );
    let start = Instant::now();
    let res = db.execute(&req);
    let elapsed = start.elapsed();
    println!("  TEXT_SEARCH (no table): {:?}  result={:?}", elapsed, res);

    // Remember (same as benchmark section 13)
    let req =
        req_from_json(r#"{"operation":"remember","table":"b_mem","data":{"content":"test"}}"#);
    let start = Instant::now();
    let res = db.execute(&req);
    let elapsed = start.elapsed();
    println!("  REMEMBER (no table): {:?}  result={:?}", elapsed, res);

    println!("\n  *** CONCLUSION: Every operation returns Err(TableNotFound) ***");
    println!("  *** The benchmark's `let _ = db.execute(&req)` silently discards these ***");
}

// ─── Phase 2: With proper create_table ────────────────────────────────

#[test]
fn verify_insert_single() {
    section!("2a. Insert single (WITH create_table)");
    let db = PksDb::open_memory().unwrap();
    create_table_crud(&db, "v_ins");

    let mut ok_count = 0u64;
    let mut err_count = 0u64;
    let count = 1000u64;

    let start = Instant::now();
    for i in 0..count {
        let req = req_from_json(&format!(
            r#"{{"operation":"insert","table":"v_ins","data":{{"id":{},"name":"u{}","age":25}}}}"#,
            i, i
        ));
        match db.execute(&req) {
            Ok(res) => {
                if res.error.is_some() {
                    err_count += 1;
                    if err_count <= 3 {
                        eprintln!("  INSERT error at i={}: {:?}", i, res.error);
                    }
                } else {
                    ok_count += 1;
                }
            }
            Err(e) => {
                err_count += 1;
                if err_count <= 3 {
                    eprintln!("  INSERT Err at i={}: {}", e, i);
                }
            }
        }
    }
    let elapsed = start.elapsed();
    let us_per = elapsed.as_secs_f64() * 1_000_000.0 / count as f64;

    println!(
        "  insert_single x{}: total={:.1}us  avg={:.1}us/op  ok={} err={}",
        count,
        elapsed.as_secs_f64() * 1e6,
        us_per,
        ok_count,
        err_count
    );
    assert!(ok_count > 0, "All inserts failed or returned errors!");
}

#[test]
fn verify_insert_batch_100() {
    section!("2b. Insert batch 100 (WITH create_table)");
    let db = PksDb::open_memory().unwrap();
    create_table_crud(&db, "v_batch");

    let rows: Vec<_> = (0..100)
        .map(|j| json!({"id": j, "name": format!("b{}", j)}))
        .collect();
    let req = pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::DsqpOperation::Insert,
        table: "v_batch".into(),
        data: json!(rows),
        ..Default::default()
    };

    let start = Instant::now();
    let res = db.execute(&req).unwrap();
    let elapsed = start.elapsed();

    println!(
        "  insert_batch_100: {:?}  rows={} total={:?} error={:?}",
        elapsed,
        res.data.len(),
        res.total,
        res.error
    );
    assert!(
        res.error.is_none(),
        "Batch insert returned error: {:?}",
        res.error
    );
}

#[test]
fn verify_select_full_1k() {
    section!("2c. Select full 1K (WITH create_table)");
    let db = PksDb::open_memory().unwrap();
    create_table_crud(&db, "v_sel");

    let mut inserted = 0u64;
    for i in 0..1000u64 {
        let req = req_from_json(&format!(
            r#"{{"operation":"insert","table":"v_sel","data":{{"id":{},"name":"u{}","age":{},"score":{}}}}}"#,
            i,
            i,
            20 + i % 50,
            i as f64 * 1.5
        ));
        let res = db.execute(&req).unwrap();
        if res.error.is_none() {
            inserted += 1;
        }
    }
    println!("  inserted {} / 1000 rows", inserted);

    let req = req_from_json(r#"{"operation":"select","table":"v_sel"}"#);
    let start = Instant::now();
    let res = db.execute(&req).unwrap();
    let elapsed = start.elapsed();

    report!("select_full_1k", elapsed, res.data.len(), res.total);
    println!("  error={:?}  error_code={:?}", res.error, res.error_code);

    assert!(
        res.error.is_none(),
        "Select returned error: {:?}",
        res.error
    );
    assert!(!res.data.is_empty(), "Select returned 0 rows!");
    if inserted == 1000 {
        assert!(
            res.data.len() == 1000,
            "Expected 1000 rows back, got {}",
            res.data.len()
        );
    }
}

#[test]
#[ignore = "性能基准：cargo test --release --test bench_verify -- --ignored，详见 bench.md"]
fn verify_select_filter_1k() {
    section!("2d. Select filter (age > 40, WITH create_table)");
    let db = PksDb::open_memory().unwrap();
    create_table_crud(&db, "v_filt");

    for i in 0..1000u64 {
        let req = req_from_json(&format!(
            r#"{{"operation":"insert","table":"v_filt","data":{{"id":{},"name":"u{}","age":{},"score":{}}}}}"#,
            i,
            i,
            20 + i % 50,
            i as f64 * 1.5
        ));
        let _ = db.execute(&req);
    }

    let req =
        req_from_json(r#"{"operation":"select","table":"v_filt","filters":{"age":{"$gt":40}}}"#);
    let start = Instant::now();
    match db.execute(&req) {
        Ok(res) => {
            let elapsed = start.elapsed();
            report!("select_filter_1k", elapsed, res.data.len(), res.total);
            println!("  error={:?}", res.error);
        }
        Err(e) => {
            let elapsed = start.elapsed();
            println!("  select_filter_1k FAILED: {:?} ({:?})", e, elapsed);
            println!(
                "  *** Filter on field 'age' requires entity graph association - benchmark also hit this! ***"
            );
        }
    }
}

#[test]
#[ignore = "性能基准：cargo test --release --test bench_verify -- --ignored，详见 bench.md"]
fn verify_update() {
    section!("2e. Update (WITH create_table)");
    let db = PksDb::open_memory().unwrap();
    create_table_crud(&db, "v_upd");

    for i in 0..100u64 {
        let _ = db.execute(&req_from_json(&format!(
            r#"{{"operation":"insert","table":"v_upd","data":{{"id":{},"name":"n{}","age":25}}}}"#,
            i, i
        )));
    }

    let req = req_from_json(
        r#"{"operation":"update","table":"v_upd","filters":{"id":42},"data":{"age":99}}"#,
    );
    let start = Instant::now();
    let res = db.execute(&req).unwrap();
    let elapsed = start.elapsed();

    report!("update", elapsed, res.data.len(), res.total);
    println!("  error={:?}", res.error);

    // Verify the update took effect
    let sel = req_from_json(r#"{"operation":"select","table":"v_upd","filters":{"id":42}}"#);
    match db.execute(&sel) {
        Ok(sel_res) => {
            println!("  verify select after update: rows={}", sel_res.data.len());
            if !sel_res.data.is_empty() {
                let age = sel_res.data[0].get("age");
                println!("  age after update = {:?}", age);
            }
        }
        Err(e) => {
            println!("  verify select after update FAILED: {:?}", e);
            println!("  *** Select with filter also needs entity graph association ***");
        }
    }
}

#[test]
fn verify_delete() {
    section!("2f. Delete (WITH create_table)");
    let db = PksDb::open_memory().unwrap();
    create_table_crud(&db, "v_del");

    for i in 0..50u64 {
        let _ = db.execute(&req_from_json(&format!(
            r#"{{"operation":"insert","table":"v_del","data":{{"id":{},"name":"n{}","age":25}}}}"#,
            i, i
        )));
    }

    // Check count before
    let sel = req_from_json(r#"{"operation":"select","table":"v_del"}"#);
    let before = db.execute(&sel).unwrap();
    println!("  rows before delete: {}", before.data.len());

    let req = req_from_json(r#"{"operation":"delete","table":"v_del","filters":{"id":25}}"#);
    let start = Instant::now();
    let res = db.execute(&req).unwrap();
    let elapsed = start.elapsed();

    report!("delete", elapsed, res.data.len(), res.total);
    println!("  error={:?}", res.error);

    let after = db.execute(&sel).unwrap();
    println!(
        "  rows after delete: {} (was {}, expected {})",
        after.data.len(),
        before.data.len(),
        before.data.len() - 1
    );
}

#[test]
fn verify_upsert() {
    section!("2g. Upsert (WITH create_table)");
    let db = PksDb::open_memory().unwrap();
    create_table_upsert(&db, "v_ups");

    let req = req_from_json(
        r#"{"operation":"upsert","table":"v_ups","filters":{"id":1},"data":{"name":"original","age":30}}"#,
    );
    let res1 = db.execute(&req).unwrap();
    println!(
        "  upsert (insert): rows={} error={:?}",
        res1.data.len(),
        res1.error
    );

    let req2 = req_from_json(
        r#"{"operation":"upsert","table":"v_ups","filters":{"id":1},"data":{"name":"updated","age":99}}"#,
    );
    let start = Instant::now();
    let res2 = db.execute(&req2).unwrap();
    let elapsed = start.elapsed();

    report!("upsert", elapsed, res2.data.len(), res2.total);

    let sel = req_from_json(r#"{"operation":"select","table":"v_ups","filters":{"id":1}}"#);
    match db.execute(&sel) {
        Ok(sel_res) => {
            if !sel_res.data.is_empty() {
                let name = sel_res.data[0].get("name");
                println!("  name after upsert: {:?}", name);
            } else {
                println!("  upsert verify: no rows found");
            }
        }
        Err(e) => {
            println!("  upsert verify select FAILED: {:?}", e);
        }
    }
}

#[test]
#[ignore = "性能基准：cargo test --release --test bench_verify -- --ignored，详见 bench.md"]
fn verify_aggregate_count_1k() {
    section!("2h. Aggregate count on 1K (WITH create_table)");
    let db = PksDb::open_memory().unwrap();
    create_table_crud(&db, "v_agg");

    for i in 0..1000u64 {
        let _ = db.execute(&req_from_json(&format!(
            r#"{{"operation":"insert","table":"v_agg","data":{{"id":{},"name":"u{}","age":{},"score":{}}}}}"#,
            i, i, 20 + i % 50, i as f64 * 1.5
        )));
    }

    let req = req_from_json(
        r#"{"operation":"aggregate","table":"v_agg","aggregate":{"aggregates":[{"function":"count","field":"id","alias":"total"}]}}"#,
    );
    let start = Instant::now();
    let res = db.execute(&req).unwrap();
    let elapsed = start.elapsed();

    report!("aggregate_count_1k", elapsed, res.data.len(), res.total);
    println!("  error={:?}", res.error);
    if !res.data.is_empty() {
        println!("  aggregate result: {:?}", res.data[0]);
    }
    assert!(res.error.is_none(), "Aggregate error: {:?}", res.error);
    assert!(!res.data.is_empty(), "Aggregate returned empty data!");
}

#[test]
fn verify_text_search_500() {
    section!("2i. Text search (BM25 on 500 docs, WITH create_table)");
    let db = PksDb::open_memory().unwrap();
    create_table_text(&db, "v_text");

    let mut inserted = 0u64;
    for i in 0..500u64 {
        let req = req_from_json(&format!(
            r#"{{"operation":"insert","table":"v_text","data":{{"id":{},"content":"这是第{}篇文章关于Rust数据库开发和AI Agent技术"}}}}"#,
            i, i
        ));
        let res = db.execute(&req).unwrap();
        if res.error.is_none() {
            inserted += 1;
        }
    }
    println!("  inserted {} / 500 docs for text search", inserted);

    let req = req_from_json(
        r#"{"operation":"textsearch","table":"v_text","query_text":"Rust 数据库","top_k":10}"#,
    );
    let start = Instant::now();
    let res = db.execute(&req).unwrap();
    let elapsed = start.elapsed();

    report!("text_search_500", elapsed, res.data.len(), res.total);
    println!("  error={:?}  error_code={:?}", res.error, res.error_code);
    if !res.data.is_empty() {
        println!("  first result: {:?}", res.data[0]);
    }
    // Report results regardless of pass/fail
}

#[test]
#[ignore = "性能基准：cargo test --release --test bench_verify -- --ignored，详见 bench.md"]
fn verify_remember_recall() {
    section!("2j. Remember + Recall (WITH create_table)");
    let db = PksDb::open_memory().unwrap();
    create_table_memory(&db, "v_mem");

    let mut remembered = 0u64;
    for i in 0..100u64 {
        let req = req_from_json(&format!(
            r#"{{"operation":"remember","table":"v_mem","data":{{"content":"用户喜欢Rust和Python编程语言{}"}}}}"#,
            i
        ));
        let res = db.execute(&req).unwrap();
        if res.error.is_none() {
            remembered += 1;
        } else if i == 0 {
            eprintln!("  remember[0] error: {:?}", res.error);
        }
    }
    println!("  remembered {} / 100", remembered);

    let req = req_from_json(
        r#"{"operation":"recall","table":"v_mem","query_text":"用户喜欢什么编程语言","top_k":5}"#,
    );
    let start = Instant::now();
    let res = db.execute(&req).unwrap();
    let elapsed = start.elapsed();

    report!("recall_100mem", elapsed, res.data.len(), res.total);
    println!("  error={:?}", res.error);
    if !res.data.is_empty() {
        for (idx, row) in res.data.iter().enumerate().take(3) {
            println!(
                "  recall[{}]: {:?}",
                idx,
                row.get("content").unwrap_or(&json!(null))
            );
        }
    }
}

#[test]
#[ignore = "性能基准：cargo test --release --test bench_verify -- --ignored，详见 bench.md"]
fn verify_observe() {
    section!("2k. Observe (WITH create_table)");
    let db = PksDb::open_memory().unwrap();
    create_table_minimal(&db, "v_obs");

    let req = req_from_json(r#"{"operation":"observe","table":"v_obs"}"#);
    let start = Instant::now();
    let res = db.execute(&req).unwrap();
    let elapsed = start.elapsed();

    report!("observe", elapsed, res.data.len(), res.total);
    println!("  error={:?}", res.error);
}

#[test]
fn verify_saga() {
    section!("2l. Saga 3-step (WITH create_table)");
    let db = PksDb::open_memory().unwrap();
    create_table_minimal(&db, "v_saga");
    create_table_minimal(&db, "vs1");
    create_table_minimal(&db, "vs2");
    create_table_minimal(&db, "vs3");

    let req = req_from_json(
        r#"{"operation":"saga","table":"v_saga","steps":[{"name":"s1","operation":"insert","table":"vs1","data":{"id":1}},{"name":"s2","operation":"insert","table":"vs2","data":{"id":2}},{"name":"s3","operation":"insert","table":"vs3","data":{"id":3}}]}"#,
    );
    let start = Instant::now();
    let res = db.execute(&req).unwrap();
    let elapsed = start.elapsed();

    report!("saga_3steps", elapsed, res.data.len(), res.total);
    println!("  error={:?}", res.error);
}

#[test]
fn verify_pipeline() {
    section!("2m. Pipeline 3-step (WITH create_table)");
    let db = PksDb::open_memory().unwrap();
    create_table_minimal(&db, "v_pipe");
    create_table_minimal(&db, "vp1");
    create_table_minimal(&db, "vp2");
    create_table_minimal(&db, "vp3");

    let req = req_from_json(
        r#"{"operation":"pipeline","table":"v_pipe","pipeline_steps":[{"name":"p1","operation":"insert","table":"vp1","data":{"id":1}},{"name":"p2","operation":"insert","table":"vp2","data":{"id":2}},{"name":"p3","operation":"insert","table":"vp3","data":{"id":3}}],"error_policy":"fail_fast"}"#,
    );
    let start = Instant::now();
    let res = db.execute(&req).unwrap();
    let elapsed = start.elapsed();

    report!("pipeline_3steps", elapsed, res.data.len(), res.total);
    println!("  error={:?}", res.error);
}

// ─── Multi-iteration timing (real ops) ────────────────────────────────

#[test]
#[ignore = "性能基准：cargo test --release --test bench_verify -- --ignored，详见 bench.md"]
fn verify_multi_iteration_timing() {
    section!("Multi-iteration timing (REAL operations, WITH create_table)");

    let db = PksDb::open_memory().unwrap();
    create_table_crud(&db, "t_timing");

    // Insert 1000 rows
    for i in 0..1000u64 {
        let req = req_from_json(&format!(
            r#"{{"operation":"insert","table":"t_timing","data":{{"id":{},"name":"u{}","age":{},"score":{}}}}}"#,
            i,
            i,
            20 + i % 50,
            i as f64 * 1.5
        ));
        db.execute(&req).unwrap();
    }

    // Warm up
    for _ in 0..100 {
        let req = req_from_json(r#"{"operation":"select","table":"t_timing"}"#);
        let res = db.execute(&req).unwrap();
        assert!(
            res.data.len() == 1000,
            "warmup select returned {} rows",
            res.data.len()
        );
    }

    // Select full 1K
    let iters = 100;
    let start = Instant::now();
    for _ in 0..iters {
        let req = req_from_json(r#"{"operation":"select","table":"t_timing"}"#);
        let res = db.execute(&req).unwrap();
        assert!(
            res.data.len() == 1000,
            "select returned {} rows",
            res.data.len()
        );
    }
    let select_elapsed = start.elapsed();
    let select_us = select_elapsed.as_secs_f64() * 1_000_000.0 / iters as f64;

    // Select filter
    let start = Instant::now();
    let mut filter_ok = false;
    for _ in 0..iters {
        let req = req_from_json(
            r#"{"operation":"select","table":"t_timing","filters":{"age":{"$gt":40}}}"#,
        );
        let Ok(res) = db.execute(&req) else {
            continue;
        };
        if !res.data.is_empty() {
            filter_ok = true;
        }
    }
    let filter_elapsed = start.elapsed();
    let filter_us = if filter_ok {
        filter_elapsed.as_secs_f64() * 1_000_000.0 / iters as f64
    } else {
        -1.0
    };

    // Aggregate
    let start = Instant::now();
    for _ in 0..iters {
        let req = req_from_json(
            r#"{"operation":"aggregate","table":"t_timing","aggregate":{"aggregates":[{"function":"count","field":"id","alias":"total"}]}}"#,
        );
        let res = db.execute(&req).unwrap();
        assert!(!res.data.is_empty(), "aggregate returned empty");
    }
    let agg_elapsed = start.elapsed();
    let agg_us = agg_elapsed.as_secs_f64() * 1_000_000.0 / iters as f64;

    println!("\n  ============================================================");
    println!("  Operation                  Avg (us)     Rows");
    println!("  ============================================================");
    println!("  select_full_1k             {:>9.1} us  1000", select_us);
    println!(
        "  select_filter_1k           {:>9.1} us  ~580 {}",
        filter_us,
        if filter_ok {
            ""
        } else {
            "(FAILED - needs entity graph)"
        }
    );
    println!("  aggregate_count_1k         {:>9.1} us  1", agg_us);
    println!("  ============================================================");
    println!("\n  Compare with benchmark's reported values:");
    println!("  select_full_1k was: 0.3 us (impossibly fast - was measuring error path!)");
    println!("  Real timing with actual data: {:.1} us", select_us);

    assert!(
        select_us > 0.1,
        "select_us = {} — impossibly fast",
        select_us
    );
}
