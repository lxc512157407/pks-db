//! P1-1 双引擎写路径性能探针（benches/reports/dual_engine_regression_spike.md §3 落地产物）
//!
//! 6 操作（单条 Insert / BulkInsert 1000 / pk 点查 / 全表 scan / Update / Delete）
//! × 2 引擎（pax / bitcask）= 12 格矩阵。背景：现有性能 CI 只覆盖 PaxBackend 单形态
//! （benchmark.yml 的 professional-bench 全走 open_memory 默认 pax），bitcask 行存面零门禁。
//! Update/Delete 格为后续补齐（spike §2.1 初期降噪排除，2026-08-21 补入）。
//!
//! 运行方式（#[ignore] 门控，不进默认测试集）：
//! ```text
//! cargo test --lib --profile release-fast -- --ignored bench_dual
//! ```
//! 也会被 benchmark.yml 探针 job 的 `--ignored bench_` 前缀顺带扫到（调试构建下
//! 工作负载已控制在数十秒内完成）。
//!
//! 基线对账：`benches/reports/dual_engine_baseline.json` 按 `{os}_{arch}` 分平台记录。
//! 无基线 / 平台不匹配 → 只打印不阻断（spike 期 advisory）；有基线 → 断言吞吐
//! ≥ 0.7 × 基线。基线更新：本地跑探针后按打印值手写回 JSON。

use crate::auth::principal_context::scope_with_auth_sync;
use crate::auth::Principal;
use crate::engine::{PksDb, PksDbBuilder};
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::error::PksResult;
use crate::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Instant;

/// 每格测量轮数（取各轮最优，见 `best_of`）
const ROUNDS: usize = 7;
/// 单条 Insert 探针的操作数
const INSERT_OPS: usize = 2000;
/// BulkInsert 探针：批数 × 每批行数
const BULK_BATCHES: usize = 10;
const BULK_BATCH: usize = 1000;
/// 读探针底表行数（= BULK_BATCHES × BULK_BATCH）
const SCAN_ROWS: usize = BULK_BATCHES * BULK_BATCH;
/// pk 点查每轮次数
const PK_LOOKUPS: usize = 1000;
/// 全表 scan 每轮次数
const SCAN_REPEATS: usize = 20;
/// Update 探针每轮更新行数（幂等改 val，底表可跨轮复用）
const UPDATE_OPS: usize = 1000;
/// Delete 探针每轮删除行数（破坏性，每轮新库重装；装载不进计时）
const DELETE_OPS: usize = 2000;
/// 回归判定阈值：吞吐 ≥ 阈值 × 基线（宽松起步，见 spike 文档 §2.2）
const ASSERT_RATIO: f64 = 0.7;
const BASELINE_PATH: &str = "benches/reports/dual_engine_baseline.json";

/// 探针表结构：极简两列 KV，隔离掉无关列开销
fn probe_entity() -> EntityDef {
    fn field(name: &str, field_type: FieldType, primary_key: bool) -> FieldDef {
        FieldDef {
            name: name.into(),
            field_type,
            primary_key,
            ..Default::default()
        }
    }
    EntityDef {
        table_name: "probe_kv".into(),
        fields: vec![
            field("id", FieldType::I64, true),
            field("val", FieldType::String, false),
        ],
        ..Default::default()
    }
}

/// 构造指定引擎的内存库并建表。
/// 引擎名经 `create_memory_backend_by` 按插件真路由（builder.rs），
/// 写错名字会在 build/create 阶段直接报错，不会静默落到默认引擎。
fn open_probe_db(engine: &str) -> PksDb {
    let db = PksDbBuilder::memory()
        .with_engine(engine)
        .build()
        .unwrap_or_else(|e| panic!("构建 {engine} 引擎失败: {e}"));
    // F1 后 RBAC fail-closed（匿名仅 Select），DDL/写全部以超管身份执行
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
        db.create_table(probe_entity())
            .unwrap_or_else(|e| panic!("建 probe_kv 表失败: {e}"));
    });
    db
}

/// 以超管身份执行 DSQP 请求（授权闸门不进计时口径：两引擎走同一闸门，公平）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> PksResult<DsqpResponse> {
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
        db.execute(req)
    })
}

fn select_by_pk(id: i64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "probe_kv".into(),
        filters: HashMap::from([("id".to_string(), json!(id))]),
        ..Default::default()
    }
}

/// 批量装载 `batches` 批 × `batch` 行（读探针建底表也复用此路径）
fn bulk_load(db: &PksDb, batches: usize, batch: usize) {
    for b in 0..batches {
        let rows: Vec<Value> = (0..batch)
            .map(|i| {
                let id = (b * batch + i) as i64;
                json!({"id": id, "val": format!("v{id}")})
            })
            .collect();
        let req = DsqpRequest {
            operation: DsqpOperation::BulkInsert,
            table: "probe_kv".into(),
            data: Value::Array(rows),
            ..Default::default()
        };
        exec_as_admin(db, &req).unwrap_or_else(|e| panic!("bulk insert 失败: {e}"));
    }
}

/// 各轮取最优（而非中位数）：开发机/CI runner 的后台负载会造成整轮系统性变慢，
/// 实测中位数在背靠背两次运行间波动可达 ±35%（2026-08-20 windows 实测），
/// best-of-N 收敛到机器无干扰时的能力，是回归门禁噪声治理的标准选择。
fn best_of(v: Vec<f64>) -> f64 {
    v.into_iter().fold(f64::NEG_INFINITY, f64::max)
}

/// 单条 Insert：每轮换新库（PK 唯一），测 PK 索引 + 行缓冲的稳态成本
fn probe_insert(engine: &str) -> f64 {
    let mut rates = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let db = open_probe_db(engine);
        let t = Instant::now();
        for i in 0..INSERT_OPS as i64 {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "probe_kv".into(),
                data: json!({"id": i, "val": format!("v{i}")}),
                ..Default::default()
            };
            exec_as_admin(&db, &req).unwrap_or_else(|e| panic!("insert 失败: {e}"));
        }
        rates.push(INSERT_OPS as f64 / t.elapsed().as_secs_f64());
    }
    best_of(rates)
}

/// BulkInsert 1000/批：攒批路径（PAX 旋转 vs bitcask 追加）的主暴露面
fn probe_bulk(engine: &str) -> f64 {
    let mut rates = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let db = open_probe_db(engine);
        let t = Instant::now();
        bulk_load(&db, BULK_BATCHES, BULK_BATCH);
        rates.push(SCAN_ROWS as f64 / t.elapsed().as_secs_f64());
    }
    best_of(rates)
}

/// pk 点查：建一次底表反复测（装载不进计时），LCG 跨步访问避开顺序局部性
fn probe_pk_select(engine: &str) -> f64 {
    let db = open_probe_db(engine);
    bulk_load(&db, BULK_BATCHES, BULK_BATCH);
    // 计时前先做正确性抽查：防止测到"查不到行"的坏路径还当成快
    let first = exec_as_admin(&db, &select_by_pk(42)).expect("pk 点查失败");
    assert_eq!(first.data.len(), 1, "pk 点查应恰好命中 1 行");

    let mut rates = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let t = Instant::now();
        let mut x: u64 = 1;
        for _ in 0..PK_LOOKUPS {
            // 64 位 LCG 取高 31 位做确定性跨步，不引入 rand 依赖
            x = x
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let id = ((x >> 33) % SCAN_ROWS as u64) as i64;
            exec_as_admin(&db, &select_by_pk(id)).expect("pk 点查失败");
        }
        rates.push(PK_LOOKUPS as f64 / t.elapsed().as_secs_f64());
    }
    best_of(rates)
}

/// 全表 scan：读放大差异的主暴露面（无 filters 全表 Select）
fn probe_scan(engine: &str) -> f64 {
    let db = open_probe_db(engine);
    bulk_load(&db, BULK_BATCHES, BULK_BATCH);
    let scan_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "probe_kv".into(),
        ..Default::default()
    };
    let first = exec_as_admin(&db, &scan_req).expect("全表 scan 失败");
    assert_eq!(first.data.len(), SCAN_ROWS, "全表 scan 行数应等于装载行数");

    let mut rates = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let t = Instant::now();
        for _ in 0..SCAN_REPEATS {
            exec_as_admin(&db, &scan_req).expect("全表 scan 失败");
        }
        rates.push((SCAN_REPEATS * SCAN_ROWS) as f64 / t.elapsed().as_secs_f64());
    }
    best_of(rates)
}

/// Update（pk 定位改 val）：读-改-写全链路（定位行 + 索引反注册/重注册）。
/// 幂等操作（改成同值），底表建一次跨轮复用，装载不进计时。
fn probe_update(engine: &str) -> f64 {
    let db = open_probe_db(engine);
    bulk_load(&db, BULK_BATCHES, BULK_BATCH);
    // 正确性抽查：改完必须查得到新值（防测到"更新丢失败"的坏路径）
    let upd = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "probe_kv".into(),
        data: json!({"val": "updated"}),
        filters: HashMap::from([("id".to_string(), json!(7))]),
        ..Default::default()
    };
    exec_as_admin(&db, &upd).expect("update 失败");
    let got = exec_as_admin(&db, &select_by_pk(7)).expect("回读失败");
    assert_eq!(
        got.data
            .first()
            .and_then(|r| r.get("val"))
            .and_then(Value::as_str),
        Some("updated"),
        "update 后应读到新值"
    );

    let mut rates = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let t = Instant::now();
        for i in 0..UPDATE_OPS as i64 {
            let req = DsqpRequest {
                operation: DsqpOperation::Update,
                table: "probe_kv".into(),
                data: json!({"val": format!("u{i}")}),
                filters: HashMap::from([("id".to_string(), json!(i))]),
                ..Default::default()
            };
            exec_as_admin(&db, &req).expect("update 失败");
        }
        rates.push(UPDATE_OPS as f64 / t.elapsed().as_secs_f64());
    }
    best_of(rates)
}

/// Delete（pk 定位删行）：破坏性操作，每轮新库重装（装载不进计时）。
/// 空 filters 会被全表保护拒绝（delete.rs EXEC-001），必须带 pk 条件。
fn probe_delete(engine: &str) -> f64 {
    let mut rates = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let db = open_probe_db(engine);
        bulk_load(&db, BULK_BATCHES, BULK_BATCH);
        let t = Instant::now();
        for i in 0..DELETE_OPS as i64 {
            let req = DsqpRequest {
                operation: DsqpOperation::Delete,
                table: "probe_kv".into(),
                filters: HashMap::from([("id".to_string(), json!(i))]),
                ..Default::default()
            };
            exec_as_admin(&db, &req).expect("delete 失败");
        }
        let dur = t.elapsed();
        // 删完抽查：已删的查不到、未删的在（防"删失败但计时好看"）
        let gone = exec_as_admin(&db, &select_by_pk(0)).expect("回读失败");
        assert!(gone.data.is_empty(), "已删行应查不到");
        let keep = exec_as_admin(&db, &select_by_pk(DELETE_OPS as i64)).expect("回读失败");
        assert_eq!(keep.data.len(), 1, "未删行应还在");
        rates.push(DELETE_OPS as f64 / dur.as_secs_f64());
    }
    best_of(rates)
}

fn platform_key() -> String {
    format!("{}_{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// 有同平台基线 → 断言 ≥ ASSERT_RATIO × 基线；否则只打印（spike 期 advisory）。
/// dev 档（debug_assertions）只记录不断言：基线是 release-fast 档测的，
/// 无优化构建的吞吐天然低一个量级，跨档断言必然假阳性。CI 门禁跑 release-fast。
fn check_or_record(cell: &str, ops_per_sec: f64) {
    if cfg!(debug_assertions) {
        eprintln!("[dual-probe] {cell}: {ops_per_sec:.0} ops/s（dev 档仅记录，断言仅对 release-fast 生效）");
        return;
    }
    let key = platform_key();
    let baseline = std::fs::read_to_string(BASELINE_PATH)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v.get(&key).and_then(|p| p.get(cell)).cloned());
    let Some(cell_v) = baseline else {
        eprintln!("[dual-probe] {cell}: {ops_per_sec:.0} ops/s（平台 {key} 无基线，仅记录）");
        return;
    };
    let Some(base) = cell_v.get("ops_per_sec").and_then(Value::as_f64) else {
        eprintln!("[dual-probe] {cell}: {ops_per_sec:.0} ops/s（基线缺 ops_per_sec 字段，仅记录）");
        return;
    };
    let floor = base * ASSERT_RATIO;
    assert!(
        ops_per_sec >= floor,
        "[dual-probe] {cell} 性能回归：{ops_per_sec:.0} ops/s < {ASSERT_RATIO}×基线 \
         {base:.0}（下限 {floor:.0}）；若为硬件差异请更新 {BASELINE_PATH}"
    );
    eprintln!("[dual-probe] {cell}: {ops_per_sec:.0} ops/s ≥ {ASSERT_RATIO}×基线 {base:.0} ✅");
}

// ── 8 格矩阵：每个探针一个 #[test]，粒度到格便于 CI 定位回归面 ──

#[test]
#[ignore = "性能探针：cargo test --lib --profile release-fast -- --ignored bench_dual"]
fn bench_dual_insert_pax() {
    check_or_record("insert_pax", probe_insert("pax"));
}

#[test]
#[ignore = "性能探针：cargo test --lib --profile release-fast -- --ignored bench_dual"]
fn bench_dual_insert_bitcask() {
    check_or_record("insert_bitcask", probe_insert("bitcask"));
}

#[test]
#[ignore = "性能探针：cargo test --lib --profile release-fast -- --ignored bench_dual"]
fn bench_dual_bulk_pax() {
    check_or_record("bulk_pax", probe_bulk("pax"));
}

#[test]
#[ignore = "性能探针：cargo test --lib --profile release-fast -- --ignored bench_dual"]
fn bench_dual_bulk_bitcask() {
    check_or_record("bulk_bitcask", probe_bulk("bitcask"));
}

#[test]
#[ignore = "性能探针：cargo test --lib --profile release-fast -- --ignored bench_dual"]
fn bench_dual_pk_select_pax() {
    check_or_record("pk_select_pax", probe_pk_select("pax"));
}

#[test]
#[ignore = "性能探针：cargo test --lib --profile release-fast -- --ignored bench_dual"]
fn bench_dual_pk_select_bitcask() {
    check_or_record("pk_select_bitcask", probe_pk_select("bitcask"));
}

#[test]
#[ignore = "性能探针：cargo test --lib --profile release-fast -- --ignored bench_dual"]
fn bench_dual_scan_pax() {
    check_or_record("scan_pax", probe_scan("pax"));
}

#[test]
#[ignore = "性能探针：cargo test --lib --profile release-fast -- --ignored bench_dual"]
fn bench_dual_scan_bitcask() {
    check_or_record("scan_bitcask", probe_scan("bitcask"));
}

#[test]
#[ignore = "性能探针：cargo test --lib --profile release-fast -- --ignored bench_dual"]
fn bench_dual_update_pax() {
    check_or_record("update_pax", probe_update("pax"));
}

#[test]
#[ignore = "性能探针：cargo test --lib --profile release-fast -- --ignored bench_dual"]
fn bench_dual_update_bitcask() {
    check_or_record("update_bitcask", probe_update("bitcask"));
}

#[test]
#[ignore = "性能探针：cargo test --lib --profile release-fast -- --ignored bench_dual"]
fn bench_dual_delete_pax() {
    check_or_record("delete_pax", probe_delete("pax"));
}

#[test]
#[ignore = "性能探针：cargo test --lib --profile release-fast -- --ignored bench_dual"]
fn bench_dual_delete_bitcask() {
    check_or_record("delete_bitcask", probe_delete("bitcask"));
}
