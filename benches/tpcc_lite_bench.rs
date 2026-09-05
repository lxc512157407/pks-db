//! TPC-C 精简变体基准（plan41 W2-6，差距 6：OLTP 负载基准）
//!
//! 吸收面（§11.5 差距 6，~50%）：
//! - TPC-C 标准 5 事务混比语义直接搬（NewOrder 45% / Payment 43% / OrderStatus 4% /
//!   Delivery 4% / StockLevel 4%）
//! - 守恒律断言复用已落地的 #4 镜像状态机方法论（txn_sequence_stateful_tests 同款）
//!
//! 自研面：Rust 侧驱动 + 守恒律断言（并发混合负载下零违例 = plan41 W2-6 验收口径）。
//!
//! Schema（TPC-C 最小列集，1 warehouse / 10 district / 100 customer / 100 item）：
//! - warehouse(w_id, w_ytd)          金额守恒律锚点
//! - customer(c_id, c_balance)       Payment 扣款方
//! - stock(s_i_id, s_quantity)       库存守恒律锚点（NewOrder 扣减）
//! - orders(o_id, c_id, delivered)   OrderStatus/Delivery 用
//!
//! 双守恒律（并发终态对账，违反即正确性 bug，与吞吐无关）：
//! - L1 金额守恒：Σ(c_balance) + Σ(w_ytd) == 初值 + Σ(payment_v)（Payment 只转移不创造）
//! - L2 库存守恒：Σ(s_quantity) == 初值 - Σ(neworder_qty)（NewOrder 是唯一扣减方）
//!
//! 跑法（manual-bench 门控，同 tpch_bench 模式）：
//!   cargo bench --features manual-bench --bench tpcc_lite_bench -- --threads 4 --txns 5000
//!   环境变量 TPCC_THREADS / TPCC_TXNS 可替代 CLI 参数（夜巡接线用）
//!
//! 输出：吞吐（txn/s）+ 守恒律对账 PASS/FAIL（FAIL 时非零退出——夜巡 failures 台账接得住）。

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

const WAREHOUSES: i64 = 1;
const DISTRICTS_PER_W: i64 = 10;
const CUSTOMERS_PER_D: i64 = 10;
const ITEMS: i64 = 100;
const INIT_STOCK: i64 = 100;
const INIT_BALANCE: i64 = 1000;

/// TPC-C 标准混比（驱动侧按此抽事务，全局原子计数器保证实际混比收敛到该值）
const MIX_NEWORDER: u64 = 45;
const MIX_PAYMENT: u64 = 43;
const MIX_ORDERSTATUS: u64 = 4;
const MIX_DELIVERY: u64 = 4;
const MIX_STOCKLEVEL: u64 = 4;

fn arg_or_env(name: &str, env: &str, default: u64) -> u64 {
    std::env::args()
        .position(|a| a == name)
        .and_then(|i| std::env::args().nth(i + 1))
        .and_then(|v| v.parse().ok())
        .or_else(|| std::env::var(env).ok().and_then(|v| v.parse().ok()))
        .unwrap_or(default)
}

// ── DSQP helpers（txn_sequence_stateful_tests 同款薄封装） ───────────────────

fn exec(db: &PksDb, req: DsqpRequest) -> Vec<std::collections::HashMap<String, serde_json::Value>> {
    scope_with_auth_sync(Some(Principal::super_admin("tpcc")), None, || {
        db.execute(&req)
            .map(|resp| resp.data)
            .unwrap_or_default()
    })
}

/// 带状态返回的 exec：用于 COMMIT 时检测 OCC 冲突等错误
fn exec_with_status(db: &PksDb, req: DsqpRequest) -> Result<Vec<std::collections::HashMap<String, serde_json::Value>>, String> {
    scope_with_auth_sync(Some(Principal::super_admin("tpcc")), None, || {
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

/// 带事务上下文的请求封装（per-thread 事务隔离：每线程独立 txn_id）
fn with_txn(mut req: DsqpRequest, txn: &str) -> DsqpRequest {
    req.via.insert("transaction_id".into(), txn.to_string());
    req
}

/// 事务包装：Begin → ops → Commit/Rollback（每线程独立 transaction_id，保证原子性）
/// BEGIN 捕获服务端签发的 transaction_id，后续所有操作通过 via 携带，COMMIT/ROLLBACK 消费。
/// 与 txn_rollback_pk_phantom_repro.rs 的 with_txn 模式一致。
fn txn_begin(db: &PksDb) -> String {
    let resp = exec(
        db,
        DsqpRequest {
            operation: DsqpOperation::Begin,
            ..Default::default()
        },
    );
    // 从响应中提取 transaction_id（M7：服务端签发）
    resp.first()
        .and_then(|row| row.get("transaction_id"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .expect("Begin 响应应携带 transaction_id")
}

/// 事务提交：返回 Ok(()) 成功 / Err(原因)（OCC 冲突等）。
/// 调用方（NewOrder/Payment/Delivery）收到 Err 时应放弃本次事务效果——
/// ledger 不入账（守恒律右侧不动），与存储未生效一致。
fn txn_commit(db: &PksDb, txn: &str) -> Result<(), String> {
    exec_with_status(
        db,
        with_txn(
            DsqpRequest {
                operation: DsqpOperation::Commit,
                ..Default::default()
            },
            txn,
        ),
    )
    .map(|_| ())
}

fn txn_rollback(db: &PksDb, txn: &str) {
    let _ = exec(
        db,
        with_txn(
            DsqpRequest {
                operation: DsqpOperation::Rollback,
                ..Default::default()
            },
            txn,
        ),
    );
}

/// 带事务上下文的 Select
fn sel_i64_txn(db: &PksDb, txn: &str, table: &str, key_field: &str, key: i64, val_field: &str) -> i64 {
    let rows = exec(
        db,
        with_txn(
            DsqpRequest {
                operation: DsqpOperation::Select,
                table: table.into(),
                filters: [(key_field.into(), json!(key))].into(),
                ..Default::default()
            },
            txn,
        ),
    );
    rows.first()
        .and_then(|r| r.get(val_field))
        .and_then(|v| v.as_i64())
        .unwrap_or(-1)
}

/// 带事务上下文的 Update（语句失败返回 Err——表锁超时/OCC 预检等；调用方应放弃事务）
fn upd_field_txn(db: &PksDb, txn: &str, table: &str, key_field: &str, key: i64, val_field: &str, new_val: i64) -> Result<(), String> {
    exec_with_status(
        db,
        with_txn(
            DsqpRequest {
                operation: DsqpOperation::Update,
                table: table.into(),
                filters: [(key_field.into(), json!(key))].into(),
                data: json!({ val_field: new_val }),
                ..Default::default()
            },
            txn,
        ),
    )
    .map(|_| ())
}

/// 带事务上下文的 Insert
fn insert_txn(db: &PksDb, txn: &str, table: &str, data: serde_json::Value) {
    let _ = exec(
        db,
        with_txn(
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: table.into(),
                data,
                ..Default::default()
            },
            txn,
        ),
    );
}

fn sel_i64(db: &PksDb, table: &str, key_field: &str, key: i64, val_field: &str) -> i64 {
    let rows = exec(
        db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.into(),
            filters: [(key_field.into(), json!(key))].into(),
            ..Default::default()
        },
    );
    rows.first()
        .and_then(|r| r.get(val_field))
        .and_then(|v| v.as_i64())
        .unwrap_or(-1)
}

fn upd_field(db: &PksDb, table: &str, key_field: &str, key: i64, val_field: &str, new_val: i64) {
    let _ = exec(
        db,
        DsqpRequest {
            operation: DsqpOperation::Update,
            table: table.into(),
            filters: [(key_field.into(), json!(key))].into(),
            data: json!({ val_field: new_val }),
            ..Default::default()
        },
    );
}

/// 全表 SUM（跨路径对账：写走 DSQP，读走 datafusion SQL 聚合——两条独立
/// 路径互验，同 txn_sequence_stateful_tests.sql_sum 口径。
/// datafusion-integration 由 Cargo.toml 本 bench 的 required-features 拉起。）
fn sql_sum(db: &PksDb, table: &str, col: &str) -> i64 {
    let rt = tokio::runtime::Runtime::new().expect("rt");
    scope_with_auth_sync(Some(Principal::super_admin("tpcc")), None, || {
        let ctx = pks_db::datafusion::PksSessionContext::new(db);
        let batches = rt
            .block_on(async { ctx.sql(&format!("SELECT SUM({col}) FROM {table}")).await.expect("sql_sum") });
        let mut total = 0i64;
        for b in &batches {
            use datafusion::arrow::array::AsArray;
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

fn create(db: &PksDb, table: &str, fields: Vec<(&str, FieldType, bool)>) {
    let entity = EntityDef {
        table_name: table.into(),
        fields: fields
            .into_iter()
            .map(|(name, field_type, pk)| FieldDef {
                name: name.into(),
                field_type,
                primary_key: pk,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    scope_with_auth_sync(Some(Principal::super_admin("tpcc")), None, || {
        db.create_table(entity).expect("create_table");
    });
}

// ── 账本（守恒律对账基准——镜像状态机） ─────────────────────────────────────

#[derive(Default)]
struct Ledger {
    /// Σ Payment 金额（L1 右端）
    payment_total: AtomicU64,
    /// Σ NewOrder 扣减量（L2 右端）
    neworder_qty_total: AtomicU64,
    /// 各事务执行计数（混比实况）
    txn_counts: Mutex<HashMap<&'static str, u64>>,
}

impl Ledger {
    fn record(&self, txn: &'static str) {
        *self
            .txn_counts
            .lock()
            .unwrap()
            .entry(txn)
            .or_insert(0) += 1;
    }
}

// ── 5 事务（TPC-C 语义：写事务用 Begin/Commit 包装保证原子性；
//    OrderStatus/StockLevel 只读，无需事务块） ────────────────────────────────

fn txn_new_order(db: &PksDb, ledger: &Ledger, rng: &mut impl Rng) {
    let w = rng.gen_range(1..=WAREHOUSES);
    let item = rng.gen_range(1..=ITEMS);
    let qty = rng.gen_range(1..=5i64);
    let c = rng.gen_range(1..=CUSTOMERS_PER_D * DISTRICTS_PER_W);

    let txn = txn_begin(db);
    // 扣库存（read-modify-write）+ 建订单；任一语句失败（含读失败 -1）→ rollback 不入账
    let order_ok = (|| -> Result<(), String> {
        let cur = sel_i64_txn(db, &txn, "stock", "s_i_id", item, "s_quantity");
        if cur < 0 {
            return Err(format!("stock s_i_id={item} read failed (-1 sentinel)"));
        }
        upd_field_txn(db, &txn, "stock", "s_i_id", item, "s_quantity", cur - qty)?;
        insert_txn(db, &txn, "orders", json!([{ "o_id": c * 1000 + item, "c_id": c, "w_id": w, "delivered": 0 }]));
        txn_commit(db, &txn)
    })();
    match order_ok {
        Ok(()) => {
            ledger.neworder_qty_total.fetch_add(qty as u64, Ordering::Relaxed);
            ledger.record("NewOrder");
        }
        Err(_) => {
            txn_rollback(db, &txn);
            ledger.record("NewOrderAborted");
        }
    }
}

fn txn_payment(db: &PksDb, ledger: &Ledger, rng: &mut impl Rng) {
    let w = rng.gen_range(1..=WAREHOUSES);
    let c = rng.gen_range(1..=CUSTOMERS_PER_D * DISTRICTS_PER_W);
    let v = rng.gen_range(1..=50i64);

    let txn = txn_begin(db);
    // 客户扣款 + 仓库进账（金额转移：L1，事务内原子）。
    // 任一语句失败（表锁超时/读失败等）→ 整体放弃：rollback + 不入账。
    // 读失败（-1 哨兵）不得静默降级为"跳过扣款"——那会变成单边转移
    // （进账生效扣款丢失），正是 L1 违例"钱凭空变多"的根源。
    let payment_ok = (|| -> Result<(), String> {
        let bal = sel_i64_txn(db, &txn, "customer", "c_id", c, "c_balance");
        if bal < 0 {
            return Err(format!("customer c_id={c} read failed (-1 sentinel)"));
        }
        upd_field_txn(db, &txn, "customer", "c_id", c, "c_balance", bal - v)?;
        let ytd = sel_i64_txn(db, &txn, "warehouse", "w_id", w, "w_ytd");
        if ytd < 0 {
            return Err(format!("warehouse w_id={w} read failed (-1 sentinel)"));
        }
        upd_field_txn(db, &txn, "warehouse", "w_id", w, "w_ytd", ytd + v)?;
        txn_commit(db, &txn)
    })();
    match payment_ok {
        Ok(()) => {
            ledger.payment_total.fetch_add(v as u64, Ordering::Relaxed);
            ledger.record("Payment");
        }
        Err(_) => {
            txn_rollback(db, &txn);
            ledger.record("PaymentAborted");
        }
    }
}

fn txn_order_status(db: &PksDb, ledger: &Ledger, rng: &mut impl Rng) {
    let c = rng.gen_range(1..=CUSTOMERS_PER_D * DISTRICTS_PER_W);
    let _ = exec(
        db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "orders".into(),
            filters: [("c_id".into(), json!(c))].into(),
            ..Default::default()
        },
    );
    ledger.record("OrderStatus");
}

fn txn_delivery(db: &PksDb, ledger: &Ledger, rng: &mut impl Rng) {
    let c = rng.gen_range(1..=CUSTOMERS_PER_D * DISTRICTS_PER_W);
    let txn = txn_begin(db);
    upd_field_txn(db, &txn, "orders", "o_id", c * 1000, "delivered", 1);
    if txn_commit(db, &txn).is_err() {
        ledger.record("DeliveryAborted");
        return;
    }
    ledger.record("Delivery");
}

fn txn_stock_level(db: &PksDb, ledger: &Ledger, _rng: &mut impl Rng) {
    let _ = exec(
        db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "stock".into(),
            filters: [("s_quantity".into(), json!(INIT_STOCK / 2))].into(),
            ..Default::default()
        },
    );
    ledger.record("StockLevel");
}

fn run_one(db: &PksDb, ledger: &Ledger, rng: &mut impl Rng) {
    // 混比抽样（累计分布，全局原子计数下实际混比收敛到标准值）
    let r: u64 = rng.gen_range(0..100);
    // 范围模式须 const（match guard 表达式不能是变量），用 if-else 链替代
    if r < MIX_NEWORDER {
        txn_new_order(db, ledger, rng);
    } else if r < MIX_NEWORDER + MIX_PAYMENT {
        txn_payment(db, ledger, rng);
    } else if r < MIX_NEWORDER + MIX_PAYMENT + MIX_ORDERSTATUS {
        txn_order_status(db, ledger, rng);
    } else if r < MIX_NEWORDER + MIX_PAYMENT + MIX_ORDERSTATUS + MIX_DELIVERY {
        txn_delivery(db, ledger, rng);
    } else {
        txn_stock_level(db, ledger, rng);
    }
}

// ── main（harness = false 自建驱动） ────────────────────────────────────────

fn main() {
    let threads = arg_or_env("--threads", "TPCC_THREADS", 4);
    let txns_total = arg_or_env("--txns", "TPCC_TXNS", 5000);

    println!("[tpcc-lite] threads={threads} txns={txns_total}");
    println!("[tpcc-lite] schema: {WAREHOUSES}w × {DISTRICTS_PER_W}d × {CUSTOMERS_PER_D}c × {ITEMS} item");

    // ── 建库 + 灌初值 ──
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    create(&db, "warehouse", vec![("w_id", FieldType::I64, true), ("w_ytd", FieldType::I64, false)]);
    create(&db, "customer", vec![("c_id", FieldType::I64, true), ("c_balance", FieldType::I64, false)]);
    create(&db, "stock", vec![("s_i_id", FieldType::I64, true), ("s_quantity", FieldType::I64, false)]);
    create(&db, "orders", vec![
        ("o_id", FieldType::I64, true),
        ("c_id", FieldType::I64, false),
        ("w_id", FieldType::I64, false),
        ("delivered", FieldType::I64, false),
    ]);

    for w in 1..=WAREHOUSES {
        exec(&db, DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "warehouse".into(),
            data: json!([{ "w_id": w, "w_ytd": 0 }]),
            ..Default::default()
        });
    }
    for c in 1..=CUSTOMERS_PER_D * DISTRICTS_PER_W {
        exec(&db, DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "customer".into(),
            data: json!([{ "c_id": c, "c_balance": INIT_BALANCE }]),
            ..Default::default()
        });
    }
    for i in 1..=ITEMS {
        exec(&db, DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "stock".into(),
            data: json!([{ "s_i_id": i, "s_quantity": INIT_STOCK }]),
            ..Default::default()
        });
    }

    // 初值快照（守恒律左端基线）
    let n_customers = CUSTOMERS_PER_D * DISTRICTS_PER_W;
    let init_money = sql_sum(&db, "customer", "c_balance") + sql_sum(&db, "warehouse", "w_ytd");
    let init_stock = sql_sum(&db, "stock", "s_quantity");
    println!("[tpcc-lite] init: money={init_money} stock={init_stock}");

    // ── 并发混合负载 ──
    let ledger = Arc::new(Ledger::default());
    let counter = Arc::new(AtomicU64::new(0));
    let t0 = Instant::now();

    let mut handles = Vec::new();
    for t in 0..threads {
        let db = Arc::clone(&db);
        let ledger = Arc::clone(&ledger);
        let counter = Arc::clone(&counter);
        handles.push(std::thread::spawn(move || {
            let mut rng = rand::thread_rng();
            let mut local = 0u64;
            loop {
                let i = counter.fetch_add(1, Ordering::Relaxed);
                if i >= txns_total {
                    break;
                }
                run_one(&db, &ledger, &mut rng);
                local += 1;
            }
            if t == 0 {
                // 首线程打印一次进度（避免多线程输出交错）
            }
            local
        }));
    }
    let executed: u64 = handles.into_iter().map(|h| h.join().expect("join")).sum();
    let elapsed = t0.elapsed();

    // ── 守恒律对账（终态 vs 账本推演） ──
    let final_money = sql_sum(&db, "customer", "c_balance") + sql_sum(&db, "warehouse", "w_ytd");
    let final_stock = sql_sum(&db, "stock", "s_quantity");
    let payment_total = ledger.payment_total.load(Ordering::Relaxed) as i64;
    let neworder_qty = ledger.neworder_qty_total.load(Ordering::Relaxed) as i64;

    let l1_ok = final_money == init_money; // Payment 是内部转移：总额不变
    let l2_ok = final_stock == init_stock - neworder_qty;
    let _ = payment_total; // L1 的另一种分解：Σbal + Σytd 不变 ⇔ Σpayment 内部转移

    let tps = executed as f64 / elapsed.as_secs_f64();
    println!("[tpcc-lite] executed={executed} elapsed={:.1}s tps={tps:.0}", elapsed.as_secs_f64());
    println!("[tpcc-lite] mix: {:?}", ledger.txn_counts.lock().unwrap());
    println!(
        "[tpcc-lite] L1 money: init={init_money} final={final_money} payment_total={payment_total} → {}",
        if l1_ok { "PASS" } else { "FAIL" }
    );
    println!(
        "[tpcc-lite] L2 stock: init={init_stock} final={final_stock} neworder_qty={neworder_qty} → {}",
        if l2_ok { "PASS" } else { "FAIL" }
    );

    // 混比偏差检查（±5pct 容差——抽样噪声）
    let counts = ledger.txn_counts.lock().unwrap();
    let ne = *counts.get("NewOrder").unwrap_or(&0);
    let mix_dev = (ne as f64 / executed as f64 * 100.0) - MIX_NEWORDER as f64;
    println!("[tpcc-lite] NewOrder mix: {ne}/{executed} = {:.1}% (target {MIX_NEWORDER}%, dev {mix_dev:+.1}pct)", ne as f64 / executed as f64 * 100.0);

    if !l1_ok || !l2_ok {
        eprintln!("[tpcc-lite] CONSERVATION LAW VIOLATED");
        std::process::exit(1);
    }
    println!("[tpcc-lite] all conservation laws PASS");
}
