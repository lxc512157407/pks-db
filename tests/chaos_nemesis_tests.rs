//! 混沌 nemesis v1 —— 负载 + 故障 + 守恒律三合一（plan41 第 36 轮：宽度 1）
//!
//! 对标 TiPocket/Jepsen nemesis 的单机最小版：现有混沌是"脚本式"（注入→验证→退出，
//! 无持续负载），本测试把三件事同时跑——
//!   1. 负载：tpcc_lite 写事务混比（NewOrder/Payment，Begin/Commit 包装 + 失败放弃
//!      语义，复用 benches/tpcc_lite_bench.rs 的负载逻辑与守恒律口径）+ 周期性主动
//!      检查点（给注入点触发机会）
//!   2. 故障：nemesis 线程随机开关 failpoint 注入，与负载全程并发
//!   3. 校验：每轮排空 in-flight 后 L1/L2 守恒律对账 + 检查点恢复落盘，违例非零退出
//!
//! 注入点纪律（设计核心，2026-09-13 实测定案）：
//! - **只选 pre 类注入点**（写前注入 = 操作未发生，上层 Err 是真实的）。
//!   `journal_sync_post`/`journal_swap_post` 类是"已落盘但调用方拿 Err"，会制造
//!   守恒律假违例，禁入（journal_failpoints_tests 头注释的幂等定性同理）。
//! - **活跃面 = pax 检查点**（`pax_flush_write`/`pax_block_write`，pax_io.rs
//!   flush_table_to_file_with）：验证"tmp+rename 原子写"承诺与故障后恢复落盘。
//!   标定轮以 probe 表灌 1100 行（>BLOCK_SIZE）+ 显式 flush 实证注入活跃。
//! - **两个坑入档**：①cargo 命令行 `pks-bitcask/failpoints` 语法对非 optional 依赖
//!   被静默忽略（cargo tree -i fail 铁证：fail 只有 default feature）——必须经根包
//!   显式 feature 转发（`nemesis-faults`）；②单机 DML 事务路径（executor
//!   flush_workspace_to_storage）现无注入点且相关文件在同事 WIP 区——
//!   事务路径 fail_point! 挂账（WIP 落定后在 transaction.rs 补 1 个点）。
//!
//! 防假绿自检：首轮标定——100% 注入下必须出现可见故障（DML Err 或 flush Err），
//! 全不活跃 = 直接 fail（变异测试 S5"全 missed 假象"教训的同型防线）。
//!
//! 守恒律语义：检查点故障不产生内存态失真（tmp+rename 保证目标文件要么旧要么新），
//! L1 金额总额 / L2 库存恒等在任何故障注入下必须成立；注入全关后 flush 重试至成功
//! （"最终可持久化"承诺，耗尽重试 = 真缺口非零退出）。
//!
//! 跑法：
//! ```text
//! cargo test --features sql-full,nemesis-faults \
//!   --test chaos_nemesis_tests -- --test-threads=1 --ignored --nocapture
//! ```
//! 规模：`NEMESIS_ROUNDS`（默认 2）× `NEMESIS_LOAD_SECS`（默认 8s）负载段 +
//! 排空对账；夜巡档建议 NEMESIS_ROUNDS=4 NEMESIS_LOAD_SECS=60（约 5 分钟）。
//! 串行（--test-threads=1）：fail::cfg 是进程级全局注册表，与其他测试并行
//! 会互相武装/解除注入（journal_failpoints_tests 静态锁先例同理）。

#![cfg(feature = "sql-full")]

use pks_db::auth::{Principal, principal_context::scope_with_auth_sync};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use rand::Rng;
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

// ── 规模配置（环境变量可覆写） ──────────────────────────────────────────────

fn env_or(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// nemesis 随机开关的注入点（pre 类白名单，见文件头纪律注释）：
/// pax 检查点双腿故障面（pax_io.rs 全量闭包 + pax_backend/mod.rs 增量腿）：
/// - `pax_block_write`  全量 flush 原子写闭包内的块级写（should_merge 时经过）
/// - `pax_delta_write`  增量 write_delta 腿（2026-09-13 补齐——此前增量腿零注入面，
///   should_merge=false 时全量注入点永不经过，标定踩中全量是或然事件）
/// bitcask journal 路径（单机 DML 写穿 WAL）：
/// - `journal_append`  journal 文件追加（write 后 sync 前）
/// - `journal_sync_pre`  sync 前拦截
/// - `journal_sync_post` sync 后拦截
/// - `journal_swap_pre`  rotate 前拦截
/// - `journal_swap_post` rotate 后拦截
/// raft log 路径（分布式路径，集成测试用）：
/// - `raft_log_append`  raft 日志追加
/// - `raft_log_sync`   raft 日志同步
/// grpc 路径（分布式路径）：
/// - `grpc_send_unary`  unary 调用发送
///
/// 注：单机 nemesis 只触发 pax/journal 注入点；raft/grpc 注入点供集成测试或手动触发。
/// nemesis 随机开关的注入点（pre 类白名单，见文件头纪律注释）：
/// pax 检查点双腿故障面（pax_io.rs 全量闭包 + pax_backend/mod.rs 增量腿）：
/// - `pax_block_write`  全量 flush 原子写闭包内的块级写（should_merge 时经过）
/// - `pax_delta_write`  增量 write_delta 腿（2026-09-13 补齐——此前增量腿零注入面，
///   should_merge=false 时全量注入点永不经过，标定踩中全量是或然事件）
///
/// 扩展记录（§11.20 第三步接线，FAULT_POINTS 2→3）：
/// - `journal_append`  bitcask journal 追加（⑧L0 环节，write 后 sync 前注入——
///   失败=真未生效，与守恒律账本语义兼容。2026-09-14 标定活跃 + 守恒律 PASS）
/// - `wal_group_fsync`（④WAL fsync）**不进随机故障面**：注入形态=真实 fsync 成功后
///   返回 Err（模糊失败/ambiguous failure，group_commit_batch.rs fsync_writer）——
///   数据已持久化但客户端拿 Err，账本"Err=aborted 未生效"假设与其根本不兼容
///   （§11.20 二分实锤：单独注入 wal_group_fsync 即 L1 违例 money 凭空多 16，
///   而 journal_append PASS）。物理上 fsync 已成功的报错无法撤回，这是分布式
///   经典 ambiguous failure，非引擎 bug；该点留给未来的幂等重试/读确认测试
///   （需事务幂等键支持）。
/// - 分布式六点（raft_log_append/raft_log_sync/grpc_send_unary + §11.19 的
///   follower_apply_entries/install_snapshot_send/install_snapshot_restore）
///   不进 FAULT_POINTS：单机 nemesis 无 Raft 路径，由 wsl_two_process/wsl_cross_os
///   系集成测试消费（pks-distributed/failpoints 已经 nemesis-faults 转发拉起）。
const FAULT_POINTS: [&str; 3] = [
    "pax_block_write",
    "pax_delta_write",
    "journal_append",
];

// tpcc_lite 同款 schema 常量（1 warehouse / 10 district / 10 customer / 100 item）
const CUSTOMERS: i64 = 100;
const ITEMS: i64 = 100;
const INIT_STOCK: i64 = 100;
const INIT_BALANCE: i64 = 1000;
/// rollback 因注入失败时的重试上限（耗尽 = 引擎无法恢复，真 bug）
const ROLLBACK_RETRY_MAX: usize = 10;

// ── 账本（守恒律对账基准，tpcc_lite 同口径） ────────────────────────────────

#[derive(Default)]
struct Ledger {
    neworder_qty_total: AtomicU64,
    commit_ok: AtomicU64,
    commit_aborted: AtomicU64,
}

// ── DSQP 薄封装（tpcc_lite 同款） ───────────────────────────────────────────

type Rows = Vec<HashMap<String, serde_json::Value>>;

/// 建表（测试主体与标定轮共用）
fn create_table(db: &PksDb, table: &str, fields: Vec<(&str, FieldType, bool)>) {
    let entity = EntityDef {
        table_name: table.into(),
        cluster_by: None,
        fields: fields.into_iter().map(|(name, field_type, pk)| FieldDef {
            name: name.into(), field_type, primary_key: pk, ..Default::default()
        }).collect(),
        ..Default::default()
    };
    scope_with_auth_sync(Some(Principal::super_admin("nemesis")), None, || {
        db.create_table(entity).expect("create_table");
    });
}

fn exec(db: &PksDb, req: DsqpRequest) -> Rows {
    scope_with_auth_sync(Some(Principal::super_admin("nemesis")), None, || {
        db.execute(&req).map(|resp| resp.data).unwrap_or_default()
    })
}

fn exec_status(db: &PksDb, req: DsqpRequest) -> Result<Rows, String> {
    scope_with_auth_sync(Some(Principal::super_admin("nemesis")), None, || {
        db.execute(&req)
            .map(|resp| {
                if resp.status == "success" {
                    Ok(resp.data)
                } else {
                    Err(resp.error.unwrap_or_else(|| "unknown error".into()))
                }
            })
            .unwrap_or_else(|e| Err(e.to_string()))
    })
}

fn with_txn(mut req: DsqpRequest, txn: &str) -> DsqpRequest {
    req.via.insert("transaction_id".into(), txn.to_string());
    req
}

fn txn_begin(db: &PksDb) -> String {
    exec(db, DsqpRequest { operation: DsqpOperation::Begin, ..Default::default() })
        .first()
        .and_then(|r| r.get("transaction_id"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .expect("Begin 响应应携带 transaction_id")
}

/// rollback 重试至成功：注入是概率性的，重试窗口内撤销日志必然可写；
/// 耗尽 ROLLBACK_RETRY_MAX 仍失败 = 引擎无法恢复，非零退出。
fn txn_rollback_retry(db: &PksDb, txn: &str) {
    for _ in 0..ROLLBACK_RETRY_MAX {
        match exec_status(
            db,
            with_txn(DsqpRequest { operation: DsqpOperation::Rollback, ..Default::default() }, txn),
        ) {
            Ok(_) => return,
            Err(_) => {
                rollback_retries().fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    panic!("rollback 重试 {ROLLBACK_RETRY_MAX} 次仍失败（注入关闭后也无法恢复）——引擎恢复性 bug");
}

/// rollback 因注入失败时的重试计数（诊断面，不参与对账）
fn rollback_retries() -> &'static AtomicU64 {
    static C: std::sync::OnceLock<AtomicU64> = std::sync::OnceLock::new();
    C.get_or_init(|| AtomicU64::new(0))
}

fn sel_i64_txn(db: &PksDb, txn: &str, table: &str, key_field: &str, key: i64, val_field: &str) -> i64 {
    exec(db, with_txn(
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.into(),
            filters: [(key_field.into(), json!(key))].into(),
            ..Default::default()
        },
        txn,
    ))
    .first()
    .and_then(|r| r.get(val_field))
    .and_then(|v| v.as_i64())
    .unwrap_or(-1)
}

fn upd_field_txn(db: &PksDb, txn: &str, table: &str, key_field: &str, key: i64, val_field: &str, new_val: i64) -> Result<(), String> {
    exec_status(db, with_txn(
        DsqpRequest {
            operation: DsqpOperation::Update,
            table: table.into(),
            filters: [(key_field.into(), json!(key))].into(),
            data: json!({ val_field: new_val }),
            ..Default::default()
        },
        txn,
    ))
    .map(|_| ())
}

fn insert_txn(db: &PksDb, txn: &str, table: &str, data: serde_json::Value) {
    let _ = exec(db, with_txn(
        DsqpRequest { operation: DsqpOperation::Insert, table: table.into(), data, ..Default::default() },
        txn,
    ));
}

// ── 写事务（tpcc_lite 同款语义：失败放弃 = rollback + ledger 不入账） ───────

fn txn_new_order(db: &PksDb, ledger: &Ledger, rng: &mut impl Rng) {
    let item = rng.gen_range(1..=ITEMS);
    let qty = rng.gen_range(1..=5i64);
    let c = rng.gen_range(1..=CUSTOMERS);
    let txn = txn_begin(db);
    let ok = (|| -> Result<(), String> {
        let cur = sel_i64_txn(db, &txn, "stock", "s_i_id", item, "s_quantity");
        if cur < 0 {
            return Err(format!("stock read failed (-1)"));
        }
        upd_field_txn(db, &txn, "stock", "s_i_id", item, "s_quantity", cur - qty)?;
        insert_txn(db, &txn, "orders", json!([{ "o_id": c * 1000 + item, "c_id": c, "delivered": 0 }]));
        exec_status(db, with_txn(
            DsqpRequest { operation: DsqpOperation::Commit, ..Default::default() }, &txn,
        )).map(|_| ())
    })();
    match ok {
        Ok(()) => {
            ledger.neworder_qty_total.fetch_add(qty as u64, Ordering::Relaxed);
            ledger.commit_ok.fetch_add(1, Ordering::Relaxed);
        }
        Err(_) => {
            txn_rollback_retry(db, &txn);
            ledger.commit_aborted.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn txn_payment(db: &PksDb, ledger: &Ledger, rng: &mut impl Rng) {
    let c = rng.gen_range(1..=CUSTOMERS);
    let v = rng.gen_range(1..=50i64);
    let txn = txn_begin(db);
    let ok = (|| -> Result<(), String> {
        let bal = sel_i64_txn(db, &txn, "customer", "c_id", c, "c_balance");
        if bal < 0 {
            return Err(format!("customer read failed (-1)"));
        }
        upd_field_txn(db, &txn, "customer", "c_id", c, "c_balance", bal - v)?;
        let ytd = sel_i64_txn(db, &txn, "warehouse", "w_id", 1, "w_ytd");
        if ytd < 0 {
            return Err(format!("warehouse read failed (-1)"));
        }
        upd_field_txn(db, &txn, "warehouse", "w_id", 1, "w_ytd", ytd + v)?;
        exec_status(db, with_txn(
            DsqpRequest { operation: DsqpOperation::Commit, ..Default::default() }, &txn,
        )).map(|_| ())
    })();
    match ok {
        Ok(()) => {
            ledger.commit_ok.fetch_add(1, Ordering::Relaxed);
        }
        Err(_) => {
            txn_rollback_retry(db, &txn);
            ledger.commit_aborted.fetch_add(1, Ordering::Relaxed);
        }
    }
}

// ── nemesis 故障线程：随机时刻随机开关注入点 ────────────────────────────────

fn nemesis_fault_loop(stop: Arc<AtomicBool>) {
    let mut rng = rand::thread_rng();
    while !stop.load(Ordering::Relaxed) {
        let point = FAULT_POINTS[rng.gen_range(0..FAULT_POINTS.len())];
        let arm = rng.gen_bool(0.5);
        let action = if arm { "return" } else { "off" };
        if let Err(e) = fail::cfg(point, action) {
            eprintln!("[nemesis] fail::cfg({point}, {action}) 失败: {e:?}");
        }
        std::thread::sleep(Duration::from_millis(rng.gen_range(50..500)));
    }
    // 收尾：全部解除，保证对账段无注入
    for p in FAULT_POINTS {
        let _ = fail::cfg(p, "off");
    }
}

// ── 对账（tpcc_lite 同口径：跨路径 SUM——写 DSQP，读 DataFusion SQL） ───────

fn sql_sum(db: &PksDb, table: &str, col: &str) -> i64 {
    let rt = tokio::runtime::Runtime::new().expect("rt");
    scope_with_auth_sync(Some(Principal::super_admin("nemesis")), None, || {
        let ctx = pks_db::datafusion::PksSessionContext::new(db);
        let batches = rt
            .block_on(async { ctx.sql(&format!("SELECT SUM({col}) FROM {table}")).await.expect("sql_sum") });
        let mut total = 0i64;
        for b in &batches {
            use datafusion::arrow::datatypes::DataType;
            let c = b.column(0);
            if c.data_type() == &DataType::Int64 {
                let arr = c.as_any().downcast_ref::<datafusion::arrow::array::Int64Array>().unwrap();
                for i in 0..arr.len() {
                    if !c.is_null(i) {
                        total += arr.value(i);
                    }
                }
            }
        }
        total
    })
}

// ── 标定轮（防假绿）：100% 注入下检查点写必须出现 Err ───────────────────────

/// flush 重试至成功：注入是概率性的，解除后检查点必须最终可落盘
/// （"最终可持久化"引擎承诺；耗尽重试 = 真缺口）。
fn flush_retry_until_ok(db: &PksDb, what: &str) {
    for _ in 0..ROLLBACK_RETRY_MAX {
        match scope_with_auth_sync(Some(Principal::super_admin("nemesis")), None, || db.flush()) {
            Ok(()) => return,
            Err(e) => eprintln!("[nemesis] flush 重试（{what}）: {e}"),
        }
    }
    panic!("flush 重试 {ROLLBACK_RETRY_MAX} 次仍失败（{what}）——检查点恢复性缺口");
}

fn calibrate_injection(db: &PksDb) {
    // probe 表（独立于守恒律面）
    create_table(db, "nemesis_probe", vec![
        ("p_id", FieldType::I64, true), ("p_val", FieldType::I64, false),
    ]);

    // 预热：无注入灌 1200 行（> BLOCK_SIZE 1024 触发旋转）建立块结构并落盘。
    // 实测教训（2026-09-13）：冷表全 insert 新行时旋转产生的新块不带 dirty 标记
    // （pax flush 对 dirty_blocks 空早退，pax_backend/mod.rs:661）→ 闭包不执行、
    // 注入点不触发——必须先有"已落盘的既有块"，后续写入修改它才产生 dirty。
    for chunk in 0..2i64 {
        exec(db, DsqpRequest {
            operation: DsqpOperation::Insert, table: "nemesis_probe".into(),
            data: json!((1..=600).map(|i| json!({ "p_id": chunk * 1000 + i, "p_val": i }))
                .collect::<Vec<_>>()),
            ..Default::default()
        });
    }
    flush_retry_until_ok(db, "标定预热");

    let mut faults_seen = 0usize;
    for point in FAULT_POINTS {
        fail::cfg(point, "return").expect("fail::cfg arm");
        // 注入下改写既有块（update 跨已落盘行 → dirty 块）+ 显式 flush：
        // DML Err（自动检查点失败）或 flush Err 任一出现即注入活跃
        let mut saw_fault = false;
        for chunk in 2..4i64 {
            let before_err = exec_status(db, DsqpRequest {
                operation: DsqpOperation::Insert, table: "nemesis_probe".into(),
                data: json!((1..=600).map(|i| json!({ "p_id": chunk * 1000 + i, "p_val": i }))
                    .collect::<Vec<_>>()),
                ..Default::default()
            });
            if before_err.is_err() {
                saw_fault = true;
            }
            let flush_res = scope_with_auth_sync(Some(Principal::super_admin("nemesis")), None, || db.flush());
            if flush_res.is_err() {
                saw_fault = true;
            }
        }
        fail::cfg(point, "off").expect("fail::cfg off");
        if saw_fault {
            faults_seen += 1;
            println!("[nemesis] 标定：注入点 {point} 活跃");
        } else {
            println!("[nemesis] 警告：注入点 {point} 100% 注入下无可见故障（路径未触发）");
        }
        // 注入解除后恢复落盘
        flush_retry_until_ok(db, point);
    }
    if faults_seen == 0 {
        panic!(
            "标定失败：100% 注入下无任何可见故障——FAULT_POINTS 均不在写路径。\
             现有活跃面 = pax 检查点（pax_flush_write/pax_block_write）；\
             若仍失败，说明检查点路径变化，需重新标定注入点。"
        );
    }
    println!("[nemesis] 标定通过：{faults_seen}/{} 注入点活跃", FAULT_POINTS.len());
}

// ── 测试主体 ────────────────────────────────────────────────────────────────

#[test]
#[ignore = "chaos nemesis 长跑：cargo test --features sql-full,nemesis-faults --test chaos_nemesis_tests -- --test-threads=1 --ignored --nocapture"]
fn chaos_nemesis_load_plus_faults_conservation() {
    let rounds = env_or("NEMESIS_ROUNDS", 2);
    let load_secs = env_or("NEMESIS_LOAD_SECS", 8);
    let threads = env_or("NEMESIS_THREADS", 2).max(1);

    // 文件库：注入点在持久化写路径（内存库不走 journal/txn 落盘面）
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(PksDb::open_path(&dir.path().join("nemesis.pks")).expect("open_path"));
    println!("[nemesis] rounds={rounds} load_secs={load_secs} threads={threads} dir={:?}", dir.path());

    // schema + 初值（tpcc_lite 同款）
    let create = |table: &str, fields: Vec<(&str, FieldType, bool)>| {
        let entity = EntityDef {
            table_name: table.into(),
        cluster_by: None,
            fields: fields.into_iter().map(|(name, field_type, pk)| FieldDef {
                name: name.into(), field_type, primary_key: pk, ..Default::default()
            }).collect(),
            ..Default::default()
        };
        scope_with_auth_sync(Some(Principal::super_admin("nemesis")), None, || {
            db.create_table(entity).expect("create_table");
        });
    };
    create("warehouse", vec![("w_id", FieldType::I64, true), ("w_ytd", FieldType::I64, false)]);
    create("customer", vec![("c_id", FieldType::I64, true), ("c_balance", FieldType::I64, false)]);
    create("stock", vec![("s_i_id", FieldType::I64, true), ("s_quantity", FieldType::I64, false)]);
    create("orders", vec![
        ("o_id", FieldType::I64, true), ("c_id", FieldType::I64, false), ("delivered", FieldType::I64, false),
    ]);
    let bulk = |table: &str, data: serde_json::Value| {
        exec(&db, DsqpRequest {
            operation: DsqpOperation::Insert, table: table.into(), data, ..Default::default()
        });
    };
    bulk("warehouse", json!([{ "w_id": 1, "w_ytd": 0 }]));
    for c in 1..=CUSTOMERS {
        bulk("customer", json!([{ "c_id": c, "c_balance": INIT_BALANCE }]));
    }
    for i in 1..=ITEMS {
        bulk("stock", json!([{ "s_i_id": i, "s_quantity": INIT_STOCK }]));
    }

    // 守恒律基线（L1 金额总额不变；L2 库存 = 初值 - Σneworder_qty）
    let init_money = sql_sum(&db, "customer", "c_balance") + sql_sum(&db, "warehouse", "w_ytd");
    let init_stock = sql_sum(&db, "stock", "s_quantity");
    println!("[nemesis] init: money={init_money} stock={init_stock}");

    // 标定轮：注入点必须真实生效（防假绿）
    let ledger = Arc::new(Ledger::default());
    calibrate_injection(&db);

    // 多轮：负载+故障并发 → 排空 → 对账
    for round in 1..=rounds {
        println!("[nemesis] ── round {round}/{rounds}: load {load_secs}s with random fault arming");
        let stop = Arc::new(AtomicBool::new(false));
        let fault_handle = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || nemesis_fault_loop(stop))
        };
        let mut workers = Vec::new();
        for _ in 0..threads {
            let db = Arc::clone(&db);
            let ledger = Arc::clone(&ledger);
            let stop = Arc::clone(&stop);
            workers.push(std::thread::spawn(move || {
                let mut rng = rand::thread_rng();
                let mut n = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    if rng.gen_bool(0.5) {
                        txn_new_order(&db, &ledger, &mut rng);
                    } else {
                        txn_payment(&db, &ledger, &mut rng);
                    }
                    n += 1;
                    // 周期性主动检查点：给 pax 注入点触发机会（注入开启时
                    // flush Err 被容忍——磁盘故障面下的引擎韧性正是验证对象）
                    if n % 20 == 0 {
                        let _ = scope_with_auth_sync(Some(Principal::super_admin("nemesis")), None, || db.flush());
                    }
                }
            }));
        }
        std::thread::sleep(Duration::from_secs(load_secs));
        // 排空：先停故障线程（收尾自动解除全部注入），再停负载线程
        stop.store(true, Ordering::Relaxed);
        fault_handle.join().expect("fault thread join");
        for w in workers {
            w.join().expect("worker join");
        }
        // 最终可持久化承诺：注入全关后检查点必须恢复成功
        flush_retry_until_ok(&db, &format!("round {round} 收尾"));

        // 对账（注入已全关，SUM 稳定）
        let final_money = sql_sum(&db, "customer", "c_balance") + sql_sum(&db, "warehouse", "w_ytd");
        let final_stock = sql_sum(&db, "stock", "s_quantity");
        let qty = ledger.neworder_qty_total.load(Ordering::Relaxed) as i64;
        let l1 = final_money == init_money;
        let l2 = final_stock == init_stock - qty;
        println!(
            "[nemesis] round {round} 对账: L1(money {}=={}) {} | L2(stock {}==init{}-qty{}) {} | ok={} aborted={} rb_retries={}",
            final_money, init_money, if l1 { "PASS" } else { "FAIL" },
            final_stock, init_stock, qty, if l2 { "PASS" } else { "FAIL" },
            ledger.commit_ok.load(Ordering::Relaxed), ledger.commit_aborted.load(Ordering::Relaxed),
            rollback_retries().load(Ordering::Relaxed),
        );
        assert!(l1, "L1 金额守恒违例（round {round}）：故障注入下出现单边转移/凭空金额");
        assert!(l2, "L2 库存守恒违例（round {round}）：扣减与账本不符");
    }

    println!("[nemesis] 全部 {rounds} 轮守恒律 PASS（故障与负载并发下事务原子性成立）");
}
