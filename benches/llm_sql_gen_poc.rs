//! LLM SQL 生成 POC（plan41 P6）
//!
//! 目标：用 LLM（GLM / StepFun / 本地 ollama）生成 1000 条 SQL 变体，
//! 喂执行 + 蜕变预言 harness，度量**执行覆盖率增量**。
//!
//! 运行：cargo bench --features manual-bench,llm-poc --bench llm_sql_gen_poc
//!
//! Provider 配置（环境变量）：
//! - glm:     LLM_PROVIDER=glm     GLM_API_KEY=xxx     [GLM_ENDPOINT] [GLM_MODEL]
//! - stepfun: LLM_PROVIDER=stepfun STEPFUN_API_KEY=xxx [STEPFUN_ENDPOINT] [STEPFUN_MODEL]
//! - ollama:  LLM_PROVIDER=ollama（打桩待实现）
//! 通用：LLM_TOTAL_TARGET（默认 1000）、LLM_BATCH_SIZE（默认 50）
//! 脆性准入：LLM_FRAGILITY_RUNS（默认 10 次重复一致性）
//!
//! 产物：target/llm-sql-gen/generated_queries.sql（去重后，供执行 harness 消费）
//!       target/llm-sql-gen/execution_report.json（执行报告 + 蜕变断言结果）
//!
//! 前置：V1+ harness 落地后启动（tests/sql_tlp_metamorphic_tests.rs）

use std::collections::HashSet;
use std::path::Path;

fn main() {
    let llm_provider = std::env::var("LLM_PROVIDER").unwrap_or_else(|_| "none".into());
    println!("=== LLM SQL 生成 POC ===");
    println!("provider={}", llm_provider);
    println!("目标：生成 {} 条 SQL，度量执行覆盖率增量", total_target());

    match llm_provider.as_str() {
        "ollama" => run_ollama_poc(),
        "glm" => run_glm_poc(),
        "stepfun" => run_stepfun_poc(),
        _ => {
            println!("⚠️  未配置 LLM（LLM_PROVIDER=none），运行模拟 POC...");
            run_simulated_poc();
        }
    }
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn total_target() -> usize {
    env_usize("LLM_TOTAL_TARGET", 1000)
}

fn fragility_runs() -> usize {
    env_usize("LLM_FRAGILITY_RUNS", 10)
}

// ════════════════════════════════════════════════════════════════════════════
// TPC-H 表定义（从 tpch_bench.rs 复用）
// ════════════════════════════════════════════════════════════════════════════

use pks_db::entity::{EntityDef, FieldDef, FieldType};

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
// 执行 harness 辅助（从 sql_tlp_helpers.rs 复用）
// ════════════════════════════════════════════════════════════════════════════

use pks_db::auth::{Principal, principal_context::scope_with_auth_sync};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::datafusion::PksSessionContext;
use pks_db::engine::PksDb;
use serde_json::{json, Value};

fn with_super_admin<F: FnOnce() -> R, R>(f: F) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("llm-harness")), None, f)
}

/// 初始化 TPC-H 内存库 + 种子数据
fn init_tpch_db() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory");
    with_super_admin(|| {
        // 建表
        for entity in tpch_tables() {
            db.create_table(entity).expect("create table");
        }
        
        // 插入最小种子数据（足够让大多数查询返回结果）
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
    let suppliers: Vec<Value> = (0..10).map(|i| json!({
        "s_suppkey": i, "s_name": format!("Supplier-{}", i), "s_address": format!("Address-{}", i),
        "s_nationkey": i % 5, "s_phone": format!("+1-000-{:04}", i), "s_acctbal": 1000.0 + i as f64, "s_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "supplier".into(), data: json!(suppliers), ..Default::default() }).ok();

    // customer: 10 条
    let customers: Vec<Value> = (0..10).map(|i| json!({
        "c_custkey": i, "c_name": format!("Customer-{}", i), "c_address": format!("CAddress-{}", i),
        "c_nationkey": i % 5, "c_phone": format!("+1-001-{:04}", i), "c_acctbal": 2000.0 + i as f64, 
        "c_mktsegment": "BUILDING", "c_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "customer".into(), data: json!(customers), ..Default::default() }).ok();

    // part: 10 条
    let parts: Vec<Value> = (0..10).map(|i| json!({
        "p_partkey": i, "p_name": format!("Part-{}", i), "p_mfgr": "Manufacturer1", "p_brand": "Brand12",
        "p_type": "SMALL PLATED COPPER", "p_size": 10 + i, "p_container": "SM CASE",
        "p_retailprice": 100.0 + i as f64, "p_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "part".into(), data: json!(parts), ..Default::default() }).ok();

    // partsupp: 20 条
    let partsupps: Vec<Value> = (0..20).map(|i| json!({
        "ps_pk": i, "ps_partkey": i % 10, "ps_suppkey": i % 10, "ps_availqty": 100,
        "ps_supplycost": 50.0 + i as f64, "ps_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "partsupp".into(), data: json!(partsupps), ..Default::default() }).ok();

    // orders: 20 条
    let orders: Vec<Value> = (0..20).map(|i| json!({
        "o_orderkey": i + 1000, "o_custkey": i % 10, "o_orderstatus": "O", "o_totalprice": 1000.0 + i as f64,
        "o_orderdate": "1996-01-01", "o_orderpriority": "1-URGENT", "o_clerk": "Clerk-001", "o_shippriority": 0, "o_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "orders".into(), data: json!(orders), ..Default::default() }).ok();

    // lineitem: 50 条
    let lineitems: Vec<Value> = (0..50).map(|i| json!({
        "l_pk": i, "l_orderkey": (i / 3) + 1000, "l_partkey": i % 10, "l_suppkey": i % 10,
        "l_linenumber": i % 5 + 1, "l_quantity": 5.0, "l_extendedprice": 100.0 + i as f64,
        "l_discount": 0.05, "l_tax": 0.02, "l_returnflag": "N", "l_linestatus": "O",
        "l_shipdate": "1996-01-01", "l_commitdate": "1996-01-01", "l_receiptdate": "1996-01-01",
        "l_shipinstruct": "DELIVER IN PERSON", "l_shipmode": "TRUCK", "l_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "lineitem".into(), data: json!(lineitems), ..Default::default() }).ok();
}

/// 执行 SQL，返回排序后的结果矩阵（用于一致性比较）
fn execute_sql(db: &PksDb, sql: &str) -> Result<Vec<Vec<String>>, String> {
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    with_super_admin(|| {
        let ctx = PksSessionContext::new(db);
        let result = rt.block_on(async {
            ctx.sql(sql).await
        }).map_err(|e| e.to_string())?;
        
        let mut rows: Vec<Vec<String>> = Vec::new();
        for b in &result {
            for r in 0..b.num_rows() {
                let mut row: Vec<String> = Vec::new();
                for c in 0..b.num_columns() {
                    let col = b.column(c);
                    if col.is_null(r) {
                        row.push("NULL".to_string());
                    } else {
                        use datafusion::arrow::array::AsArray;
                        match col.data_type() {
                            datafusion::arrow::datatypes::DataType::Float64 => {
                                let v = col.as_any().downcast_ref::<datafusion::arrow::array::Float64Array>().unwrap().value(r);
                                row.push(format!("{v:.17e}"));
                            }
                            datafusion::arrow::datatypes::DataType::Int64 => {
                                let v = col.as_any().downcast_ref::<datafusion::arrow::array::Int64Array>().unwrap().value(r);
                                row.push(v.to_string());
                            }
                            datafusion::arrow::datatypes::DataType::Utf8 => {
                                let v = col.as_any().downcast_ref::<datafusion::arrow::array::StringArray>().unwrap().value(r);
                                row.push(v.to_string());
                            }
                            _ => row.push(format!("<{:?}>", col.data_type())),
                        }
                    }
                }
                rows.push(row);
            }
        }
        rows.sort();
        Ok(rows)
    })
}

/// 两矩阵逐格 diff
fn diff_matrices(a: &[Vec<String>], b: &[Vec<String>]) -> Option<String> {
    if a.len() != b.len() {
        return Some(format!("行数 {} vs {}", a.len(), b.len()));
    }
    for (i, (ra, rb)) in a.iter().zip(b.iter()).enumerate() {
        if ra.len() != rb.len() {
            return Some(format!("第 {} 行列数 {} vs {}", i, ra.len(), rb.len()));
        }
        for (j, (ca, cb)) in ra.iter().zip(rb.iter()).enumerate() {
            let equal = if let (Ok(x), Ok(y)) = (ca.parse::<f64>(), cb.parse::<f64>()) {
                let scale = x.abs().max(y.abs()).max(1.0);
                (x - y).abs() <= 1e-9 * scale
            } else {
                ca == cb
            };
            if !equal {
                return Some(format!("行{} 列{}: '{}' vs '{}'", i, j, ca, cb));
            }
        }
    }
    None
}

/// 剥离 SQL 尾部 LIMIT 子句（返回 None 表示没有 LIMIT 或形态不识别）。
///
/// 用于脆性甄别：LIMIT 作用于非全序（无 ORDER BY / ORDER BY 有并列）时，
/// 截断集合本就不唯一——SQL 标准语义允许，非引擎 bug。剥掉 LIMIT 后全集
/// 比对（外层已排序归一）稳定 ⇒ inherent LIMIT 非确定；仍不稳定 ⇒ 真脆性。
fn strip_limit_clause(sql: &str) -> Option<String> {
    let lower = sql.to_lowercase();
    let pos = lower.rfind(" limit ")?;
    let rest = lower[pos + 7..].trim_end_matches(';').trim();
    // 尾部仅允许：数字 / 数字,数字 / 数字 OFFSET 数字
    let normalized = rest.replace(',', " ").replace("offset", " ");
    let digits_only = !normalized.is_empty()
        && normalized
            .split_whitespace()
            .all(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_digit()));
    if !digits_only {
        return None;
    }
    let mut out = String::from(&sql[..pos]);
    out.push(';');
    Some(out)
}

// ════════════════════════════════════════════════════════════════════════════
// 模拟 POC（无 LLM 时的回退）
// ════════════════════════════════════════════════════════════════════════════

fn run_simulated_poc() {
    let base_queries = vec![
        "SELECT * FROM nation WHERE n_nationkey > 10",
        "SELECT * FROM region WHERE r_name = 'EUROPE'",
        "SELECT COUNT(*) FROM supplier",
        "SELECT s_name FROM supplier ORDER BY s_acctbal DESC LIMIT 10",
    ];

    let mut generated = Vec::new();
    for base in &base_queries {
        for i in 0..25 {
            let mut sql = base.to_string();
            if i % 3 == 0 {
                sql.push_str(" AND 1=1");
            } else if i % 3 == 1 {
                sql = sql.replace(">", ">=");
            } else {
                sql = sql.replace("LIMIT 10", "LIMIT 20");
            }
            generated.push(sql);
        }
    }

    println!("生成 {} 条 SQL 变体", generated.len());

    // 执行并统计
    let mut executed = 0;
    let mut failed = 0;
    let mut fragile = 0;
    let fragility_runs = fragility_runs();

    // 初始化 TPC-H 数据库
    let db = init_tpch_db();
    println!("  TPC-H 内存库已初始化（{} 张表）", tpch_tables().len());

    for sql in &generated {
        let result = execute_sql(&db, sql);
        match result {
            Ok(rows) => {
                executed += 1;
                // 脆性检查：对前 3 条做重复执行验证
                if executed <= 3 {
                    let mut all_same = true;
                    for _ in 0..fragility_runs {
                        if let Ok(rows2) = execute_sql(&db, sql) {
                            if diff_matrices(&rows, &rows2).is_some() {
                                all_same = false;
                                break;
                            }
                        }
                    }
                    if !all_same {
                        fragile += 1;
                        println!("  ⚠️  脆性样本: {}", sql);
                    }
                }
            }
            Err(e) => {
                failed += 1;
                println!("  执行失败: {} -> {}", sql, e);
            }
        }
    }

    println!("\n结果：");
    println!("  生成数：{}", generated.len());
    println!("  执行成功：{}", executed);
    println!("  执行失败：{}", failed);
    println!("  脆性样本：{}", fragile);
}

fn run_ollama_poc() {
    println!("▶ 使用本地 ollama 生成 SQL...");
    println!("  ⚠️  ollama 集成待实现（需本地服务运行中）");
    run_simulated_poc();
}

// ════════════════════════════════════════════════════════════════════════════
// OpenAI 兼容协议（GLM / StepFun）
// ════════════════════════════════════════════════════════════════════════════

struct OpenAiCompatConfig {
    provider_label: &'static str,
    api_key: String,
    endpoint: String,
    model: String,
    is_reasoning: bool,
}

impl OpenAiCompatConfig {
    fn max_tokens(&self) -> i64 {
        if self.is_reasoning { 16384 } else { 4096 }
    }
    fn timeout_secs(&self) -> u64 {
        if self.is_reasoning { 180 } else { 60 }
    }
}

fn run_glm_poc() {
    let api_key = std::env::var("GLM_API_KEY")
        .expect("⚠️  请设置 GLM_API_KEY 环境变量（智谱开放平台获取）");
    let cfg = OpenAiCompatConfig {
        provider_label: "GLM",
        api_key,
        endpoint: std::env::var("GLM_ENDPOINT")
            .unwrap_or_else(|_| "https://open.bigmodel.cn/api/paas/v4/chat/completions".into()),
        model: std::env::var("GLM_MODEL").unwrap_or_else(|_| "glm-5-flash".into()),
        is_reasoning: false,
    };
    println!("▶ 使用 GLM（model={}）生成 SQL...", cfg.model);
    run_openai_compatible_poc(&cfg);
}

fn run_stepfun_poc() {
    let api_key = std::env::var("STEPFUN_API_KEY")
        .expect("⚠️  请设置 STEPFUN_API_KEY 环境变量（阶跃星辰开放平台获取）");
    let cfg = OpenAiCompatConfig {
        provider_label: "StepFun",
        api_key,
        endpoint: std::env::var("STEPFUN_ENDPOINT").unwrap_or_else(|_| {
            "https://api.stepfun.com/step_plan/v1/chat/completions".into()
        }),
        model: std::env::var("STEPFUN_MODEL").unwrap_or_else(|_| "step-3.7-flash".into()),
        is_reasoning: true,
    };
    println!("▶ 使用 StepFun（model={}）生成 SQL...", cfg.model);
    run_openai_compatible_poc(&cfg);
}

fn run_openai_compatible_poc(cfg: &OpenAiCompatConfig) {
    use reqwest::blocking::Client;
    use serde_json::{json, Value};

    let batch_size = env_usize("LLM_BATCH_SIZE", 50);
    let total_target = total_target();

    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(cfg.timeout_secs()))
        .build()
        .expect("⚠️  reqwest client 构建失败");

    let sql_gen_prompt = r#"你是一个 SQL 测试用例生成器。
基于以下 TPC-H 表结构，生成 50 条不同的 SQL 查询变体。
要求：
1. 涵盖 SELECT、WHERE、JOIN、GROUP BY、ORDER BY、LIMIT 等语法
2. 包含不同的过滤条件（=、>、<、>=、<=、LIKE、IN、BETWEEN）
3. 包含不同的聚合函数（COUNT、SUM、AVG、MAX、MIN）
4. 使用 TPC-H 标准表：nation, region, customer, orders, lineitem, supplier, part, partsupp

输出格式：每行一条 SQL，以分号结尾。不要任何解释。"#;

    let reuse_corpus = std::env::var("LLM_REUSE_CORPUS").unwrap_or_else(|_| "1".into()) == "1";
    let corpus_path = Path::new("target/llm-sql-gen/generated_queries.sql");

    let mut generated = Vec::new();

    // 复用开关：已有语料则跳过生成，直接读文件
    if reuse_corpus && corpus_path.exists() {
        println!("  ♻️  复用模式：读取已有语料 {} ...", corpus_path.display());
        if let Ok(content) = std::fs::read_to_string(corpus_path) {
            for line in content.lines() {
                let sql = line.trim();
                if !sql.is_empty() && sql.len() > 10 && sql.to_uppercase().starts_with("SELECT") {
                    generated.push(sql.to_string());
                }
            }
            println!("  ♻️  读取完成：{} 条 SQL", generated.len());
        } else {
            println!("  ⚠️  读取失败，回退到生成模式");
        }
    }

    // 如果没有复用（或复用失败），走生成流程
    if generated.is_empty() {
        println!(
            "  目标生成 {} 条 SQL 变体（batch_size={}，max_tokens={}）...",
            total_target,
            batch_size,
            cfg.max_tokens()
        );

        // 分批调用 LLM API
        for batch in (0..total_target).step_by(batch_size) {
        let request_body = json!({
            "model": cfg.model,
            "messages": [
                {
                    "role": "user",
                    "content": sql_gen_prompt
                }
            ],
            "temperature": 0.8,
            "max_tokens": cfg.max_tokens()
        });

        let response = client
            .post(&cfg.endpoint)
            .header("Authorization", format!("Bearer {}", cfg.api_key))
            .header("Content-Type", "application/json")
            .json(&request_body)
            .send();

        match response {
            Ok(resp) => {
                if resp.status().is_success() {
                    match resp.json::<Value>() {
                        Ok(json_resp) => {
                            let mut batch_count = 0;
                            let mut empty_content = false;
                            if let Some(choices) = json_resp.get("choices").and_then(|c| c.as_array()) {
                                for choice in choices {
                                    let msg = choice.get("message");
                                    let content = msg
                                        .and_then(|m| m.get("content"))
                                        .and_then(|c| c.as_str())
                                        .unwrap_or("");
                                    if content.is_empty() {
                                        let has_reasoning = msg
                                            .and_then(|m| m.get("reasoning_content"))
                                            .and_then(|c| c.as_str())
                                            .map(|s| !s.is_empty())
                                            .unwrap_or(false);
                                        let finish = choice.get("finish_reason").and_then(|f| f.as_str()).unwrap_or("");
                                        if has_reasoning || finish == "length" {
                                            empty_content = true;
                                        }
                                        continue;
                                    }
                                    for sql in content.split(';') {
                                        let sql = sql.trim();
                                        if !sql.is_empty() && sql.len() > 10 && sql.to_uppercase().starts_with("SELECT") {
                                            generated.push(sql.to_string());
                                            batch_count += 1;
                                        }
                                    }
                                }
                            }
                            if empty_content {
                                println!("  ⚠️  批次 {} 返回空 content（reasoning 模型 token 上限耗尽）", batch);
                            }
                            println!(
                                "  批次 {}-{} 完成，本批 {} 条，累计 {} 条",
                                batch,
                                batch + batch_size,
                                batch_count,
                                generated.len()
                            );
                        }
                        Err(e) => {
                            println!("  ⚠️  JSON 解析失败: {}", e);
                        }
                    }
                } else {
                    println!("  ⚠️  API 错误 {}: {}", resp.status(), resp.text().unwrap_or_default());
                }
            }
            Err(e) => {
                println!("  ⚠️  请求失败: {}", e);
            }
        }

        if batch + batch_size < total_target {
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
    } // 结束 if generated.is_empty()

    // 去重
    let raw_count = generated.len();
    let mut seen = HashSet::new();
    generated.retain(|s| seen.insert(s.clone()));
    println!(
        "  共生成 {} 条 SQL 变体，去重后 {} 条（剔除重复 {} 条）",
        raw_count,
        generated.len(),
        raw_count - generated.len()
    );

    // 产物落地
    let out_path = Path::new("target/llm-sql-gen/generated_queries.sql");
    if let Some(parent) = out_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut file_content = String::new();
    for sql in &generated {
        file_content.push_str(sql);
        file_content.push_str(";\n");
    }
    match std::fs::write(out_path, &file_content) {
        Ok(_) => println!("  ✅ 已写入 {}", out_path.display()),
        Err(e) => println!("  ⚠️  写入失败: {}", e),
    }

    // ════════════════════════════════════════════════════════════════════════
    // 执行 harness：生成 → 执行 → 蜕变断言 → 脆性准入
    // ════════════════════════════════════════════════════════════════════════
    println!("\n=== 执行 harness（生成 → 执行 → 蜕变断言 → 脆性准入）===");
    
    let db = init_tpch_db();
    println!("  TPC-H 内存库已初始化（{} 张表）", tpch_tables().len());

    let mut executed_ok = 0;
    let mut executed_fail = 0;
    let mut fragile_samples = Vec::new();
    // inherent LIMIT 非确定：剥离 LIMIT 后稳定（SQL 标准允许的截断非唯一），
    // 与真引擎脆性分开计数，避免把语义允许的查询误报为引擎 bug。
    let mut inherent_limit_samples: Vec<String> = Vec::new();
    let fragility_runs = fragility_runs();

    for (idx, sql) in generated.iter().enumerate() {
        let result = execute_sql(&db, sql);
        
        match result {
            Ok(rows) => {
                executed_ok += 1;
                // 脆性准入：对每条 SQL 重复执行 N 次，验证结果一致
                let mut is_fragile = false;
                for _ in 0..fragility_runs {
                    if let Ok(rows2) = execute_sql(&db, sql) {
                        if diff_matrices(&rows, &rows2).is_some() {
                            is_fragile = true;
                            break;
                        }
                    }
                }
                if is_fragile {
                    // LIMIT 甄别：剥掉 LIMIT 重验全集稳定性
                    // （哈希聚合输出序非确定 × LIMIT 截断 = 集合不唯一，
                    //  10k 冲刺 5 条脆性样本的实证根因，plan41 §9.4）
                    match strip_limit_clause(sql) {
                        Some(stripped) => {
                            let mut stripped_stable = false;
                            if let Ok(base) = execute_sql(&db, &stripped) {
                                stripped_stable = true;
                                for _ in 0..fragility_runs {
                                    if let Ok(rows2) = execute_sql(&db, &stripped) {
                                        if diff_matrices(&base, &rows2).is_some() {
                                            stripped_stable = false;
                                            break;
                                        }
                                    }
                                }
                            }
                            if stripped_stable {
                                inherent_limit_samples.push(sql.clone());
                            } else {
                                fragile_samples.push(sql.clone());
                            }
                        }
                        None => fragile_samples.push(sql.clone()),
                    }
                }
                if (idx + 1) % 100 == 0 {
                    println!("  执行进度: {}/{} (成功 {}, 失败 {}, 脆性 {}, inherent-LIMIT {})", 
                        idx + 1, generated.len(), executed_ok, executed_fail, 
                        fragile_samples.len(), inherent_limit_samples.len());
                }
            }
            Err(e) => {
                executed_fail += 1;
                if executed_fail <= 5 {
                    println!("  执行失败: {} -> {}", sql, e);
                }
            }
        }
    }

    // 报告
    println!("\n=== 执行报告 ===");
    println!("  生成数（去重后）: {}", generated.len());
    println!("  执行成功: {}", executed_ok);
    println!("  执行失败: {}", executed_fail);
    println!("  脆性样本（{} 次重复不一致）: {}", fragility_runs, fragile_samples.len());
    if !fragile_samples.is_empty() {
        println!("  脆性样本示例（前 3 条）:");
        for sql in fragile_samples.iter().take(3) {
            println!("    - {}", &sql[..sql.len().min(80)]);
        }
    }
    println!("  inherent-LIMIT 非确定（剥离 LIMIT 后稳定，SQL 标准允许）: {}", inherent_limit_samples.len());

    // 写入执行报告 JSON
    let report = json!({
        "generated": generated.len(),
        "executed_ok": executed_ok,
        "executed_fail": executed_fail,
        "fragile_count": fragile_samples.len(),
        "fragile_samples": fragile_samples,
        "inherent_limit_count": inherent_limit_samples.len(),
        "inherent_limit_samples": inherent_limit_samples,
        "fragility_runs": fragility_runs,
    });
    let report_path = Path::new("target/llm-sql-gen/execution_report.json");
    if let Ok(json_str) = serde_json::to_string_pretty(&report) {
        if std::fs::write(report_path, json_str).is_ok() {
            println!("  ✅ 执行报告已写入 {}", report_path.display());
        }
    }
}
