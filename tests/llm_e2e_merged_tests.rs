//! LLM-E2E 合并战役 runner（plan47 B4，§2.1 设计）
//!
//! 五层语料×判卷矩阵的执行端骨架。**生成与执行解耦**：LLM 只在免费窗产语料
//! 文件，本 runner 消费文件执行判卷——无 LLM 依赖，白天可重放回归。
//!
//! 语料目录 `tests/fixtures/llm_e2e/`：
//!   - `scenarios/*.json`        A3/A4 场景（fields + steps，步骤内联 verify）
//!   - `a2_protocol_edge.jsonl`  A2 协议面边界语料（逐行一条 op，共享边界表）
//!
//! 层次映射：A1 单发 SQL 轰炸走 P6 harness（benches/llm_sql_gen_poc.rs，
//! corpus `target/llm-sql-gen/generated_queries.sql`，所有权在同事，此处不重复）。
//!
//! 运行门控：默认只跑 fixture schema lint（秒级、零引擎）；
//! 实际执行加 `--ignored`：
//!
//! ```text
//! cargo test --test llm_e2e_merged_tests                          # 仅 lint
//! cargo test --test llm_e2e_merged_tests -- --ignored --test-threads=1  # 重放全部语料
//! ```

use pks_db::auth::{scope_principal, Principal};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, RequestMeta};
use pks_db::PksDb;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const FIXTURE_DIR: &str = "tests/fixtures/llm_e2e";
const KNOWN_OPS: &[&str] = &[
    "insert", "bulk_insert", "select", "update", "delete", "upsert", "begin", "commit", "rollback",
];
/// 事务控制操作：不需要表名参数（DsqpOperation 文档口径）。
const TXN_OPS: &[&str] = &["begin", "commit", "rollback"];
const KNOWN_EXPECT: &[&str] = &["ok", "error", "any"];
const KNOWN_VERIFY: &[&str] = &["row_count", "sum", "field_equals"];
const KNOWN_TYPES: &[&str] = &["I64", "F64", "String", "Bool"];

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE_DIR)
}

// ── fixture 解析 ──

/// 场景步骤（setup 与 steps 共用同一 schema）。
struct Step {
    op: String,
    filters: HashMap<String, Value>,
    data: Value,
    expect: String,
    verify: Option<Value>,
    meta: Option<Value>,
}

impl Step {
    fn parse(v: &Value, ctx: &str) -> Result<Self, String> {
        let op = v
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{ctx}: 缺 op"))?
            .to_string();
        if !KNOWN_OPS.contains(&op.as_str()) {
            return Err(format!("{ctx}: 未知 op `{op}`"));
        }
        let expect = v
            .get("expect")
            .and_then(Value::as_str)
            .unwrap_or("ok")
            .to_string();
        if !KNOWN_EXPECT.contains(&expect.as_str()) {
            return Err(format!("{ctx}: 未知 expect `{expect}`"));
        }
        let verify = v.get("verify").cloned();
        if let Some(verify) = &verify {
            let kind = verify
                .get("kind")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{ctx}: verify 缺 kind"))?;
            if !KNOWN_VERIFY.contains(&kind) {
                return Err(format!("{ctx}: 未知 verify kind `{kind}`"));
            }
        }
        let filters = v
            .get("filters")
            .and_then(Value::as_object)
            .map(|m| m.iter().map(|(k, val)| (k.clone(), val.clone())).collect())
            .unwrap_or_default();
        Ok(Step {
            op,
            filters,
            data: v.get("data").cloned().unwrap_or(Value::Null),
            expect,
            verify,
            meta: v.get("meta").cloned(),
        })
    }
}

/// 场景文件 = 表结构 + 步骤序列。
struct Scenario {
    id: String,
    stratum: String,
    fields: Vec<(String, String, bool, bool)>, // (name, type, pk, nullable)
    steps: Vec<Step>,
}

fn parse_scenario(v: &Value, ctx: &str) -> Result<Scenario, String> {
    let id = v
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{ctx}: 缺 id"))?
        .to_string();
    let stratum = v
        .get("stratum")
        .and_then(Value::as_str)
        .unwrap_or("A4")
        .to_string();
    let mut fields = Vec::new();
    for f in v
        .get("fields")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{ctx}: 缺 fields"))?
    {
        let name = f
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{ctx}: field 缺 name"))?;
        let ftype = f
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{ctx}: field {name} 缺 type"))?;
        if !KNOWN_TYPES.contains(&ftype) {
            return Err(format!("{ctx}: field {name} 未知类型 {ftype}"));
        }
        fields.push((
            name.to_string(),
            ftype.to_string(),
            f.get("primary_key").and_then(Value::as_bool).unwrap_or(false),
            f.get("nullable").and_then(Value::as_bool).unwrap_or(true),
        ));
    }
    if fields.is_empty() {
        return Err(format!("{ctx}: fields 为空"));
    }
    let mut steps = Vec::new();
    for (i, s) in v
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{ctx}: 缺 steps"))?
        .iter()
        .enumerate()
    {
        steps.push(Step::parse(s, format!("{ctx}: step#{i}").as_str())?);
    }
    if steps.is_empty() {
        return Err(format!("{ctx}: steps 为空"));
    }
    Ok(Scenario {
        id,
        stratum,
        fields,
        steps,
    })
}

fn load_scenarios() -> Result<Vec<(PathBuf, Scenario)>, String> {
    let dir = fixture_dir().join("scenarios");
    let mut out = Vec::new();
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .map_err(|e| format!("读 {dir:?} 失败: {e}"))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
        .collect();
    entries.sort();
    for path in entries {
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{path:?}: {e}"))?;
        let v: Value = serde_json::from_str(&text).map_err(|e| format!("{path:?}: {e}"))?;
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        out.push((path.clone(), parse_scenario(&v, &name)?));
    }
    if out.is_empty() {
        return Err(format!("{dir:?} 无场景文件"));
    }
    Ok(out)
}

/// 装载 fixture 目录下全部 `*.jsonl` 语料文件（每文件一个分区，独立引擎重放）。
/// 现约定所有 jsonl 共用边界表形态 id/amount/memo——新表形态进 scenarios/*.json。
fn load_jsonl_corpus() -> Result<Vec<(PathBuf, Vec<(String, Step)>)>, String> {
    let dir = fixture_dir();
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .map_err(|e| format!("读 {dir:?} 失败: {e}"))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "jsonl").unwrap_or(false))
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(format!("{dir:?} 无 *.jsonl 语料"));
    }
    let mut out = Vec::new();
    for path in files {
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{path:?}: {e}"))?;
        let mut entries = Vec::new();
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with("//") {
                continue;
            }
            let v: Value = serde_json::from_str(line)
                .map_err(|e| format!("{path:?}:{line_no}行: {e}", line_no = i + 1))?;
            let id = v
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{path:?}:{line_no}行: 缺 id", line_no = i + 1))?;
            entries.push((id.to_string(), Step::parse(&v, id)?));
        }
        if entries.is_empty() {
            return Err(format!("{path:?} 无语料"));
        }
        out.push((path, entries));
    }
    Ok(out)
}

// ── 引擎执行 ──

fn build_entity(table: &str, fields: &[(String, String, bool, bool)]) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        cluster_by: None,
        fields: fields
            .iter()
            .map(|(name, ty, pk, nullable)| FieldDef {
                name: name.clone(),
                field_type: match ty.as_str() {
                    "F64" => FieldType::F64,
                    "String" => FieldType::String,
                    "Bool" => FieldType::Bool,
                    _ => FieldType::I64,
                },
                primary_key: *pk,
                nullable: *nullable,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

fn build_request(table: &str, step: &Step, txn: Option<&str>) -> DsqpRequest {
    let operation = match step.op.as_str() {
        "select" => DsqpOperation::Select,
        "update" => DsqpOperation::Update,
        "delete" => DsqpOperation::Delete,
        "upsert" => DsqpOperation::Upsert,
        "bulk_insert" => DsqpOperation::BulkInsert,
        "begin" => DsqpOperation::Begin,
        "commit" => DsqpOperation::Commit,
        "rollback" => DsqpOperation::Rollback,
        _ => DsqpOperation::Insert,
    };
    // 事务内步骤（含 commit/rollback 本身）按协议经 via 携带服务端签发的事务 ID
    let mut via = HashMap::new();
    if let Some(id) = txn {
        via.insert("transaction_id".to_string(), id.to_string());
    }
    DsqpRequest {
        operation,
        // 事务控制语句不带表名
        table: if TXN_OPS.contains(&step.op.as_str()) { String::new() } else { table.to_string() },
        filters: step.filters.clone(),
        data: step.data.clone(),
        via,
        // 意图闸门（plan37 S5）：毁灭性操作需 meta.why 蛇形意图标签
        meta: step.meta.as_ref().map(|m| RequestMeta {
            why: m.get("why").and_then(Value::as_str).map(str::to_string),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// 执行单步并判卷。`txn` = 当前活跃事务（begin 签发，commit/rollback 消费）。
fn run_step(
    db: &PksDb,
    table: &str,
    step: &Step,
    ctx: &str,
    txn: &mut Option<String>,
) -> Result<(), String> {
    let resp = match db.execute(&build_request(table, step, txn.as_deref())) {
        Ok(resp) => resp,
        // 引擎 Err = 请求被拒（如重复主键）：expect=error/any 时这正是期望结果
        Err(e) => match step.expect.as_str() {
            "error" | "any" => return Ok(()),
            _ => return Err(format!("{ctx}: 引擎错误 {e}")),
        },
    };
    match step.op.as_str() {
        // M7：事务 ID 由服务端签发，begin 从响应 data 取回
        "begin" => {
            *txn = resp
                .data
                .first()
                .and_then(|row| row.get("transaction_id"))
                .and_then(Value::as_str)
                .map(str::to_string);
            if txn.is_none() {
                return Err(format!("{ctx}: begin 成功但响应未携带 transaction_id"));
            }
        }
        "commit" | "rollback" => *txn = None,
        _ => {}
    }
    match step.expect.as_str() {
        "ok" if resp.status != "success" => {
            return Err(format!("{ctx}: 期望成功，实际 status={} error={:?}", resp.status, resp.error));
        }
        "error" if resp.status == "success" => {
            return Err(format!("{ctx}: 期望报错，实际成功（语义缺口：该非法输入被放行）"));
        }
        _ => {}
    }
    if let Some(verify) = &step.verify {
        if resp.status != "success" {
            return Err(format!("{ctx}: verify 前置失败 status={}", resp.status));
        }
        let kind = verify.get("kind").and_then(Value::as_str).unwrap_or("");
        match kind {
            "row_count" => {
                let want = verify.get("equals").and_then(Value::as_u64).unwrap_or(0) as usize;
                if resp.data.len() != want {
                    return Err(format!(
                        "{ctx}: row_count 期望 {want} 实际 {}（rows={:?}）",
                        resp.data.len(),
                        resp.data
                    ));
                }
            }
            "sum" => {
                let column = verify
                    .get("column")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("{ctx}: sum 缺 column"))?;
                let want = verify
                    .get("equals")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| format!("{ctx}: sum 缺 equals"))?;
                let mut acc: i128 = 0;
                for row in &resp.data {
                    let cell = row.get(column).ok_or_else(|| {
                        format!("{ctx}: sum 列 {column} 缺失（select 未返回该列？）")
                    })?;
                    let n = cell
                        .as_i64()
                        .map(i128::from)
                        .or_else(|| cell.as_str().and_then(|s| s.parse::<i64>().ok()).map(i128::from))
                        .ok_or_else(|| format!("{ctx}: sum 列 {column} 非数值 {cell}"))?;
                    acc += n;
                }
                if acc != i128::from(want) {
                    return Err(format!("{ctx}: sum({column}) 期望 {want} 实际 {acc}"));
                }
            }
            "field_equals" => {
                let column = verify
                    .get("column")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("{ctx}: field_equals 缺 column"))?;
                let want = verify
                    .get("value")
                    .ok_or_else(|| format!("{ctx}: field_equals 缺 value"))?;
                if resp.data.len() != 1 {
                    return Err(format!(
                        "{ctx}: field_equals 需恰好 1 行，实际 {}",
                        resp.data.len()
                    ));
                }
                let got = resp.data[0]
                    .get(column)
                    .ok_or_else(|| format!("{ctx}: field_equals 列 {column} 缺失"))?;
                if got != want {
                    return Err(format!("{ctx}: {column} 期望 {want} 实际 {got}（值 roundtrip 漂移）"));
                }
            }
            _ => unreachable!("lint 已挡未知 kind"),
        }
    }
    Ok(())
}

/// 单场景全步骤执行（独立内存库、唯一表名、超管 scope）。
fn run_scenario(sc: &Scenario, table: &str) -> Result<(), String> {
    let db = PksDb::open_memory().map_err(|e| format!("{}: open_memory {e}", sc.id))?;
    db.create_table(build_entity(table, &sc.fields))
        .map_err(|e| format!("{}: create_table {e}", sc.id))?;
    let rt = tokio::runtime::Runtime::new()
        .map_err(|e| format!("{}: tokio {e}", sc.id))?;
    let mut failures = Vec::new();
    rt.block_on(scope_principal(Some(Principal::super_admin("llm-e2e")), async {
        let mut txn: Option<String> = None;
        for (i, step) in sc.steps.iter().enumerate() {
            if let Err(e) = run_step(&db, table, step, &format!("{}#{}", sc.id, i), &mut txn) {
                failures.push(e);
            }
        }
    }));
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("{}: {} 步判卷失败\n  - {}", sc.id, failures.len(), failures.join("\n  - ")))
    }
}

static EDGE_COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn unique_table(base: &str) -> String {
    let n = EDGE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    format!("{base}_p{}_t{}", std::process::id(), n)
}

// ── 测试入口 ──

/// 默认跑：语料 schema lint（零引擎，秒级）。防坏 fixture 混入树。
#[test]
fn fixture_schema_lint() {
    let scenarios = load_scenarios().expect("场景语料加载");
    let jsonl = load_jsonl_corpus().expect("边界语料加载");
    let n: usize = jsonl.iter().map(|(_, e)| e.len()).sum();
    println!(
        "lint 通过：{} 场景 + {} 文件 {} 条边界语料",
        scenarios.len(),
        jsonl.len(),
        n
    );
}

/// A3/A4 场景重放（--ignored）。每场景独立内存库，逐步判卷。
#[test]
#[ignore = "plan47 B4：显式重放语料（--ignored --test-threads=1）"]
fn a4_scenarios_replay() {
    let scenarios = load_scenarios().expect("场景语料加载");
    let mut failures = Vec::new();
    // 诊断过滤：LLM_E2E_ONLY=<子串> 只跑 id 含该子串的场景（定位进程内状态累积）
    let only = std::env::var("LLM_E2E_ONLY").ok();
    let scenarios: Vec<_> = scenarios
        .into_iter()
        .filter(|(_, sc)| only.as_ref().map(|o| sc.id.contains(o.as_str())).unwrap_or(true))
        .collect();
    for (path, sc) in &scenarios {
        let table = unique_table(&sc.id);
        println!("▶ [{}] {} ({:?})", sc.stratum, sc.id, path);
        if let Err(e) = run_scenario(sc, &table) {
            failures.push(e);
        }
    }
    assert!(
        failures.is_empty(),
        "{} 个场景判卷失败：\n{}",
        failures.len(),
        failures.join("\n====\n")
    );
}

/// A2/A5 协议面语料重放（--ignored）。每个 *.jsonl 文件独立引擎+独立边界表。
#[test]
#[ignore = "plan47 B4：显式重放语料（--ignored --test-threads=1）"]
fn jsonl_corpus_replay() {
    let files = load_jsonl_corpus().expect("边界语料加载");
    let fields = vec![
        ("id".to_string(), "I64".to_string(), true, false),
        ("amount".to_string(), "I64".to_string(), false, true),
        ("memo".to_string(), "String".to_string(), false, true),
    ];
    let rt = tokio::runtime::Runtime::new().expect("tokio");
    let mut failures = Vec::new();
    let mut total = 0usize;
    for (path, corpus) in &files {
        total += corpus.len();
        let table = unique_table("llm_e2e_edge");
        let db = PksDb::open_memory().expect("open_memory");
        db.create_table(build_entity(&table, &fields)).expect("create_table");
        let mut txn: Option<String> = None;
        rt.block_on(scope_principal(Some(Principal::super_admin("llm-e2e")), async {
            for (id, step) in corpus {
                if let Err(e) = run_step(&db, &table, step, id, &mut txn) {
                    failures.push(format!("[{:?}] {e}", path.file_name().unwrap()));
                }
            }
        }));
    }
    assert!(
        failures.is_empty(),
        "{} 条边界语料判卷失败：\n{}",
        failures.len(),
        failures.join("\n====\n")
    );
    println!("jsonl 语料重放通过：{} 文件 {} 用例", files.len(), total);
}

// 防止 unused 警告（Map 在 filters 构造处经由 serde 反序列化路径使用）。
#[allow(dead_code)]
fn _map_type_anchor(_: Map<String, Value>) {}

/// 案3 最小复现（2026-10-23 交互轮）：agent_meeting_rebook 5 步序列
/// ins(1,60)→del(1)→ins(1,90)→select→ins(1,1,expect=error) 的去 fixture 化
/// 直排版本——判定第 5 步 PK 重复 insert 是拒（DuplicateKey）还是吞（覆盖）。
#[test]
fn case3_pk_duplicate_minimal_repro() {
    use serde_json::json;
    let db = PksDb::open_memory().expect("open_memory");
    db.create_table(build_entity(
        "case3_t",
        &[
            ("id".to_string(), "I64".to_string(), true, false),
            ("amount".to_string(), "I64".to_string(), false, true),
        ],
    ))
    .expect("create_table");
    let rt = tokio::runtime::Runtime::new().expect("tokio");
    rt.block_on(scope_principal(Some(Principal::super_admin("case3")), async {
        let ins = |v: serde_json::Value| DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "case3_t".into(),
            filters: Default::default(),
            data: v,
            via: Default::default(),
            meta: None,
            ..Default::default()
        };
        // 步骤 1：ins(1,60)
        let r1 = db.execute(&ins(json!({"id": 1, "amount": 60})));
        println!("[1] ins(1,60) -> ok? {}", r1.is_ok());
        // 步骤 2：del(1)
        let r2 = db.execute(&DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "case3_t".into(),
            filters: serde_json::from_value(json!({"id": 1})).unwrap(),
            data: Default::default(),
            via: Default::default(),
            meta: None,
            ..Default::default()
        });
        println!("[2] del(1) -> ok? {}", r2.is_ok());
        // 步骤 3：ins(1,90)
        let r3 = db.execute(&ins(json!({"id": 1, "amount": 90})));
        println!("[3] ins(1,90) -> ok? {}", r3.is_ok());
        // 步骤 5：ins(1,1) —— 期望 Err(DuplicateKey)（案3 永久回归锚：
        // bitcask 直灌路径墓碑清理修复前此步被静默吞掉）
        let r5 = db.execute(&ins(json!({"id": 1, "amount": 1})));
        assert!(r5.is_err(), "案3 回归锚：重复 PK ins 必须拒绝，实际成功（墓碑漏清理复发）");
        assert!(r5.err().map(|e| e.to_string().contains("Duplicate")).unwrap_or(false));
        // 行数用 select 全表取（PksDb 未向测试暴露 storage 直读）
        let rs = db.execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "case3_t".into(),
            filters: Default::default(),
            data: Default::default(),
            via: Default::default(),
            meta: None,
            ..Default::default()
        });
        let n = rs.map(|r| r.data.len()).unwrap_or(usize::MAX);
        assert_eq!(n, 1, "案3 回归锚：拒绝后应恰 1 行（原行保留）");
    }));
}
