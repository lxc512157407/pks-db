//! LLM-E2E A1 层——P6 万条 SQL corpus 重放（plan47 B4 §2.1）
//!
//! 语料来源：`target/llm-sql-gen/generated_queries.sql`（9,613 条去重 SQL，
//! 由 P6 = `benches/llm_sql_gen_poc.rs` 生成，该文件为同事所有，此处只读其
//! 产物、只移植其 harness）。TPC-H 8 表 schema + 最小种子从 P6 原样移植
//! （注释随代码迁移）。
//!
//! 判卷口径（V1 执行层）：语句可执行=通过；报错按"LLM 幻觉类/引擎类"二分
//! ——引擎类报错非零即潜在发现（打印样本人工定性）。
//! 结果级判卷（V2 TLP / V3 DuckDB 差分）为本文件后续扩展位。
//!
//! 运行门控：
//! ```text
//! cargo test --test llm_e2e_a1_sql_replay --features sql-full -- --ignored
//! ```
//! corpus 文件缺失时优雅跳过（target/ 不入库，P6 夜巡跑过才有）。
//! 环境变量：`A1_REPLAY_LIMIT`（默认 0=全量 9,613 条）。
#![cfg(feature = "sql-full")]

use pks_db::auth::{Principal, principal_context::scope_with_auth_sync};
use pks_db::datafusion::PksSessionContext;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::json;

// ════════════════════════════════════════════════════════════════════════════
// TPC-H 表定义（自 benches/llm_sql_gen_poc.rs 原样移植，注释随代码迁移）
// ════════════════════════════════════════════════════════════════════════════

fn tpch_tables() -> Vec<EntityDef> {
    vec![
        nation_entity(),
        region_entity(),
        supplier_entity(),
        customer_entity(),
        part_entity(),
        partsupp_entity(),
        orders_entity(),
        lineitem_entity(),
    ]
}

fn nation_entity() -> EntityDef {
    EntityDef {
        table_name: "nation".into(),
        fields: vec![
            FieldDef { name: "n_nationkey".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "n_name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "n_regionkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "n_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn region_entity() -> EntityDef {
    EntityDef {
        table_name: "region".into(),
        fields: vec![
            FieldDef { name: "r_regionkey".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "r_name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "r_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn supplier_entity() -> EntityDef {
    EntityDef {
        table_name: "supplier".into(),
        fields: vec![
            FieldDef { name: "s_suppkey".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "s_name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "s_address".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "s_nationkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "s_phone".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "s_acctbal".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "s_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn customer_entity() -> EntityDef {
    EntityDef {
        table_name: "customer".into(),
        fields: vec![
            FieldDef { name: "c_custkey".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "c_name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "c_address".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "c_nationkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "c_phone".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "c_acctbal".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "c_mktsegment".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "c_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn part_entity() -> EntityDef {
    EntityDef {
        table_name: "part".into(),
        fields: vec![
            FieldDef { name: "p_partkey".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "p_name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "p_mfgr".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "p_brand".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "p_type".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "p_size".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "p_container".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "p_retailprice".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "p_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn partsupp_entity() -> EntityDef {
    EntityDef {
        table_name: "partsupp".into(),
        fields: vec![
            FieldDef { name: "ps_pk".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "ps_partkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "ps_suppkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "ps_availqty".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "ps_supplycost".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "ps_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn orders_entity() -> EntityDef {
    EntityDef {
        table_name: "orders".into(),
        fields: vec![
            FieldDef { name: "o_orderkey".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "o_custkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "o_orderstatus".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "o_totalprice".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "o_orderdate".into(), field_type: FieldType::Date, ..Default::default() },
            FieldDef { name: "o_orderpriority".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "o_clerk".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "o_shippriority".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "o_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn lineitem_entity() -> EntityDef {
    EntityDef {
        table_name: "lineitem".into(),
        fields: vec![
            FieldDef { name: "l_pk".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "l_orderkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_partkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_suppkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_linenumber".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_quantity".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "l_extendedprice".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "l_discount".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "l_tax".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "l_returnflag".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_linestatus".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_shipdate".into(), field_type: FieldType::Date, ..Default::default() },
            FieldDef { name: "l_commitdate".into(), field_type: FieldType::Date, ..Default::default() },
            FieldDef { name: "l_receiptdate".into(), field_type: FieldType::Date, ..Default::default() },
            FieldDef { name: "l_shipinstruct".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_shipmode".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

// ════════════════════════════════════════════════════════════════════════════
// 执行 harness（移植 P6：scope 帮手 + 初始化 + 种子；Runtime 外提单实例）
// ════════════════════════════════════════════════════════════════════════════

fn with_super_admin<F: FnOnce() -> R, R>(f: F) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("llm-harness")), None, f)
}

fn init_tpch_db() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory");
    with_super_admin(|| {
        for entity in tpch_tables() {
            db.create_table(entity).expect("create table");
        }
        insert_tpch_seed_data(&db);
    });
    db
}

fn insert_tpch_seed_data(db: &PksDb) {
    // nation: 5 条
    let nations = vec![
        json!({"n_nationkey": 0, "n_name": "CHINA", "n_regionkey": 0, "n_comment": "test"}),
        json!({"n_nationkey": 1, "n_name": "USA", "n_regionkey": 1, "n_comment": "test"}),
        json!({"n_nationkey": 2, "n_name": "JAPAN", "n_regionkey": 2, "n_comment": "test"}),
        json!({"n_nationkey": 3, "n_name": "GERMANY", "n_regionkey": 3, "n_comment": "test"}),
        json!({"n_nationkey": 4, "n_name": "UK", "n_regionkey": 4, "n_comment": "test"}),
    ];
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "nation".into(), data: json!(nations), ..Default::default() }).ok();

    // region: 5 条
    let regions = vec![
        json!({"r_regionkey": 0, "r_name": "ASIA", "r_comment": "test"}),
        json!({"r_regionkey": 1, "r_name": "AMERICA", "r_comment": "test"}),
        json!({"r_regionkey": 2, "r_name": "EUROPE", "r_comment": "test"}),
        json!({"r_regionkey": 3, "r_name": "MIDDLE EAST", "r_comment": "test"}),
        json!({"r_regionkey": 4, "r_name": "AFRICA", "r_comment": "test"}),
    ];
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "region".into(), data: json!(regions), ..Default::default() }).ok();

    // supplier: 10 条
    let suppliers: Vec<serde_json::Value> = (0..10).map(|i| json!({
        "s_suppkey": i, "s_name": format!("Supplier-{}", i), "s_address": format!("Address-{}", i),
        "s_nationkey": i % 5, "s_phone": format!("+1-000-{:04}", i), "s_acctbal": 1000.0 + i as f64, "s_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "supplier".into(), data: json!(suppliers), ..Default::default() }).ok();

    // customer: 10 条
    let customers: Vec<serde_json::Value> = (0..10).map(|i| json!({
        "c_custkey": i, "c_name": format!("Customer-{}", i), "c_address": format!("CAddress-{}", i),
        "c_nationkey": i % 5, "c_phone": format!("+1-001-{:04}", i), "c_acctbal": 2000.0 + i as f64,
        "c_mktsegment": "BUILDING", "c_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "customer".into(), data: json!(customers), ..Default::default() }).ok();

    // part: 10 条
    let parts: Vec<serde_json::Value> = (0..10).map(|i| json!({
        "p_partkey": i, "p_name": format!("Part-{}", i), "p_mfgr": "Manufacturer1", "p_brand": "Brand12",
        "p_type": "SMALL PLATED COPPER", "p_size": 10 + i, "p_container": "SM CASE",
        "p_retailprice": 100.0 + i as f64, "p_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "part".into(), data: json!(parts), ..Default::default() }).ok();

    // partsupp: 20 条
    let partsupps: Vec<serde_json::Value> = (0..20).map(|i| json!({
        "ps_pk": i, "ps_partkey": i % 10, "ps_suppkey": i % 10, "ps_availqty": 100,
        "ps_supplycost": 50.0 + i as f64, "ps_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "partsupp".into(), data: json!(partsupps), ..Default::default() }).ok();

    // orders: 20 条
    let orders: Vec<serde_json::Value> = (0..20).map(|i| json!({
        "o_orderkey": i + 1000, "o_custkey": i % 10, "o_orderstatus": "O", "o_totalprice": 1000.0 + i as f64,
        "o_orderdate": "1996-01-01", "o_orderpriority": "1-URGENT", "o_clerk": "Clerk-001", "o_shippriority": 0, "o_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "orders".into(), data: json!(orders), ..Default::default() }).ok();

    // lineitem: 50 条
    let lineitems: Vec<serde_json::Value> = (0..50).map(|i| json!({
        "l_pk": i, "l_orderkey": (i / 3) + 1000, "l_partkey": i % 10, "l_suppkey": i % 10,
        "l_linenumber": i % 5 + 1, "l_quantity": 5.0, "l_extendedprice": 100.0 + i as f64,
        "l_discount": 0.05, "l_tax": 0.02, "l_returnflag": "N", "l_linestatus": "O",
        "l_shipdate": "1996-01-01", "l_commitdate": "1996-01-01", "l_receiptdate": "1996-01-01",
        "l_shipinstruct": "DELIVER IN PERSON", "l_shipmode": "TRUCK", "l_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "lineitem".into(), data: json!(lineitems), ..Default::default() }).ok();
}

/// V1 判卷执行：返回行数或错误串（错误分类留给调用方）。
/// 与 P6 一致：每条语句独立 PksSessionContext；Runtime 外提为单实例。
fn execute_sql_rows(db: &PksDb, rt: &tokio::runtime::Runtime, sql: &str) -> Result<usize, String> {
    with_super_admin(|| {
        let ctx = PksSessionContext::new(db);
        let result = rt.block_on(async { ctx.sql(sql).await }).map_err(|e| e.to_string())?;
        Ok(result.iter().map(|b| b.num_rows()).sum())
    })
}

/// "LLM 幻觉类"启发式：不存在的列/函数/表、方言误用、截断 SQL 等语料固有问题。
/// 注意：裸 `type_coercion`（无上下文）不算幻觉——那是🟡诊断质量发现
/// （错误消息丢失只剩变体名，plan47 台账登记）。
fn is_hallucination_class(err: &str) -> bool {
    let l = err.to_lowercase();
    ["column", "field", "function", "table", "unsupported", "invalid identifier", "no such", "parser", "syntax"]
        .iter()
        .any(|k| l.contains(k))
}

const CORPUS_PATH: &str = "target/llm-sql-gen/generated_queries.sql";

/// A1 重放主入口（--ignored）。V1 判卷：全量执行 P6 corpus，错误二分类汇报。
#[test]
#[ignore = "plan47 B4：A1 万条语料重放，显式运行（--features sql-full --ignored）"]
fn a1_p6_corpus_replay() {
    let path = std::path::Path::new(CORPUS_PATH);
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => {
            println!("跳过：{CORPUS_PATH} 不存在（先由 P6 夜巡生成语料）");
            return;
        }
    };
    let limit: usize = std::env::var("A1_REPLAY_LIMIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut statements: Vec<&str> = content
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if limit > 0 && statements.len() > limit {
        statements.truncate(limit);
    }
    println!("A1 重放开始：{} 条语句（limit={limit}）", statements.len());

    let db = init_tpch_db();
    let rt = tokio::runtime::Runtime::new().expect("tokio");
    let mut ok = 0usize;
    let mut hallucination = 0usize;
    let mut engine_errors: Vec<(usize, String)> = Vec::new();
    for (i, sql) in statements.iter().enumerate() {
        match execute_sql_rows(&db, &rt, sql) {
            Ok(_) => ok += 1,
            Err(e) => {
                if is_hallucination_class(&e) {
                    hallucination += 1;
                } else {
                    engine_errors.push((i, e.clone()));
                }
            }
        }
        if (i + 1) % 1000 == 0 {
            println!("  进度 {}/{}（ok={ok} 幻觉={hallucination} 引擎错={}）", i + 1, statements.len(), engine_errors.len());
        }
    }

    println!(
        "A1 重放完成：总数 {}｜通过 {ok}｜幻觉类 {hallucination}｜引擎类 {}",
        statements.len(),
        engine_errors.len()
    );
    for (i, e) in engine_errors.iter().take(10) {
        println!("  引擎类样本 #{}: {e}", i + 1);
    }
    // 结构断言：语料非空且全部执行到位（不因进度中断）
    assert!(!statements.is_empty(), "语料为空");
    assert_eq!(
        ok + hallucination + engine_errors.len(),
        statements.len(),
        "执行计数不闭合"
    );
}
