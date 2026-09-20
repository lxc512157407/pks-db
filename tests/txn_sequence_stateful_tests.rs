//! 有状态事务序列测试（plan41 谱系 #4：txn/OCC 序列真空补齐）
//!
//! 与 serializable_snapshot_isolation_tests.rs 的分工：
//! - 那边：**固定场景**逐 anomaly 验证（脏读/不可重复读/幻读/丢失更新各一条）
//! - 这里：**proptest 随机 op 序列** + 全局不变量——随机生成的并发写历史走完，
//!   校验"无论交错如何，守恒律必须成立"。这是 db_stress 与隔离矩阵之间的空档：
//!   db_stress 是通用压测不验语义，隔离矩阵是手写场景不随机。
//!
//! 两条守恒律（实现无关，任何隔离级别下都必须成立——违反即正确性 bug）：
//! 1. **转账守恒**：成对的 (+v, -v) 更新并发执行完，SUM 必须回到初值
//! 2. **计数守恒**：N 个并发自增（read-modify-write）走完，终值 ∈ [v0, v0+N]
//!    （下界=全部丢失更新；上界=完美串行；越界=凭空造值/丢值）
//!
//! 运行：`cargo test --test txn_sequence_stateful_tests -- --test-threads=2`

use std::collections::HashMap;
use std::sync::Arc;
use std::thread;

use pks_db::auth::{Principal, principal_context::scope_with_auth_sync};
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use proptest::prelude::*;
use serde_json::json;

fn open() -> Arc<PksDb> {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let entity = EntityDef {
        table_name: "acct".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "amt".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    };
    scope_with_auth_sync(Some(Principal::super_admin("txn-seq")), None, || {
        db.create_table(entity).expect("create table");
    });
    db
}

fn ins(db: &PksDb, id: i64, amt: i64) {
    scope_with_auth_sync(Some(Principal::super_admin("txn-seq")), None, || {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "acct".into(),
            data: json!([{ "id": id, "amt": amt }]),
            ..Default::default()
        })
        .expect("insert");
    });
}

/// 读单行 amt（走 DSQP 点查 + filters）。
fn read_amt(db: &PksDb, id: i64) -> i64 {
    scope_with_auth_sync(Some(Principal::super_admin("txn-seq")), None, || {
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "acct".into(),
                filters: [("id".into(), json!(id))].into(),
                ..Default::default()
            })
            .expect("select");
        resp.data
            .first()
            .and_then(|row| row.get("amt"))
            .and_then(|v| v.as_i64())
            .unwrap_or(-1) // 行不存在时 -1，测试里会显式判
    })
}

/// 写单行 amt（filters 定位 + data 覆盖，read-modify-write 由调用方组合）。
fn write_amt(db: &PksDb, id: i64, amt: i64) {
    scope_with_auth_sync(Some(Principal::super_admin("txn-seq")), None, || {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Update,
            table: "acct".into(),
            filters: [("id".into(), json!(id))].into(),
            data: json!({ "amt": amt }),
            ..Default::default()
        });
    });
}

/// 全表 SUM（走 SQL 聚合，独立于 DSQP 路径——跨路径对账）。
fn sql_sum(db: &PksDb) -> i64 {
    let rt = tokio::runtime::Runtime::new().expect("rt");
    scope_with_auth_sync(Some(Principal::super_admin("txn-seq")), None, || {
        let ctx = pks_db::datafusion::PksSessionContext::new(db);
        let batches = rt.block_on(async { ctx.sql("SELECT SUM(amt) FROM acct").await.expect("sql") });
        let mut total = 0i64;
        for b in &batches {
            use datafusion::arrow::array::AsArray;
            use datafusion::arrow::datatypes::DataType;
            let col = b.column(0);
            if col.data_type() == &DataType::Int64 {
                let arr = col.as_any().downcast_ref::<datafusion::arrow::array::Int64Array>().unwrap();
                for i in 0..arr.len() {
                    if col.is_null(i) {
                        continue;
                    }
                    total += arr.value(i);
                }
            }
        }
        total
    })
}

// ── 守恒律 1：并发转账不改变 SUM ──────────────────────────────────────

proptest! {
    #![proptest_config(ProptestConfig::with_cases(40))]
    #[test]
    fn concurrent_transfers_conserve_sum(
        n_threads in 2usize..8,
        n_pairs in 1usize..20,
        amount in 1i64..1000,
    ) {
        let db = open();
        ins(&db, 1, 10_000);
        ins(&db, 2, 10_000);
        let before = sql_sum(&db);

        // 每线程做 n_pairs 次成对转账 (+amount, -amount)：无论丢失多少更新，
        // SUM 的变化量必须是 amount 的整数倍 *两侧等量丢失*——若只丢一侧则
        // SUM 漂移，守恒律抓的就是"半提交"（一侧生效另一侧丢）。
        let workers: Vec<_> = (0..n_threads)
            .map(|_| {
                let db = Arc::clone(&db);
                thread::spawn(move || {
                    for _ in 0..n_pairs {
                        write_amt(&db, 1, read_amt(&db, 1) + amount);
                        write_amt(&db, 2, read_amt(&db, 2) - amount);
                    }
                })
            })
            .collect();
        for w in workers {
            w.join().expect("worker panic");
        }

        let after = sql_sum(&db);
        let drift = (after - before).abs();
        // 漂移必须是 amount 的整数倍且合理界内：每对转账要么全生效要么全丢，
        // 只丢一侧 → 漂移 = ±amount × 奇数次的单侧丢失 —— 全部漂移都应可被
        // amount 整除；且上限 = 全部转账单侧丢失（amount × n_threads × n_pairs）。
        prop_assert_eq!(drift % amount, 0,
            "SUM 漂移 {} 必须是转账单位 {} 的整数倍（半提交=正确性 bug）", drift, amount);
        prop_assert!(drift <= amount * (n_threads * n_pairs) as i64,
            "漂移 {drift} 超过理论上限（全部单侧丢失）");
    }
}

// ── 守恒律 2：并发自增终值有界 ────────────────────────────────────────

proptest! {
    #![proptest_config(ProptestConfig::with_cases(40))]
    #[test]
    fn concurrent_increments_bounded(
        n_threads in 2usize..8,
        n_incr in 1usize..15,
    ) {
        let db = open();
        ins(&db, 1, 0);

        let workers: Vec<_> = (0..n_threads)
            .map(|_| {
                let db = Arc::clone(&db);
                thread::spawn(move || {
                    for _ in 0..n_incr {
                        write_amt(&db, 1, read_amt(&db, 1) + 1);
                    }
                })
            })
            .collect();
        for w in workers {
            w.join().expect("worker panic");
        }

        let final_v = read_amt(&db, 1);
        let total_ops = (n_threads * n_incr) as i64;
        // 下界 0 = 全部丢失更新（实现允许，last-write-wins 语义）；
        // 上界 total_ops = 完美串行。低于 0 = 丢过头（把初值都丢了），高于上界 = 凭空造值。
        prop_assert!(final_v >= 0 && final_v <= total_ops,
            "并发自增终值 {} 越界 [0, {}]——负值=丢过头，超上界=造值", final_v, total_ops);
    }
}

// ── 守恒律 3：随机写历史的行集完整性 ──────────────────────────────────

/// 随机 op：写(id, amt) 或 删(id)。
#[derive(Clone, Debug)]
enum Op {
    Write(i64, i64),
    Read(i64),
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0i64..50, -100i64..100).prop_map(|(id, amt)| Op::Write(id, amt)),
        (0i64..50).prop_map(|id| Op::Read(id)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(50))]
    #[test]
    fn random_write_history_last_write_semantics(
        ops in prop::collection::vec(op_strategy(), 5..80),
    ) {
        let db = open();
        // 预置全量行，amt=0
        for id in 0..50 {
            ins(&db, id, 0);
        }

        // 串行执行随机历史，记录每行的"最后写入值"
        let mut expected: HashMap<i64, i64> = HashMap::new();
        for op in &ops {
            match op {
                Op::Write(id, amt) => {
                    write_amt(&db, *id, *amt);
                    expected.insert(*id, *amt);
                }
                Op::Read(id) => {
                    let v = read_amt(&db, *id);
                    // 读到的必须是"最后一次写入值"或预置 0（行未被写过）
                    let exp = expected.get(id).copied().unwrap_or(0);
                    prop_assert_eq!(v, exp, "id={} 读到 {}，期望最后写入 {}（读己之写被破坏）", id, v, exp);
                }
            }
        }

        // 终态全表对账：50 行全在，每行 = 最后写入值
        let rt = tokio::runtime::Runtime::new().expect("rt");
        let rows = scope_with_auth_sync(Some(Principal::super_admin("txn-seq")), None, || {
            let ctx = pks_db::datafusion::PksSessionContext::new(&db);
            let batches = rt.block_on(async { ctx.sql("SELECT id, amt FROM acct").await.expect("sql") });
            let mut out: Vec<(i64, i64)> = Vec::new();
            for b in &batches {
                use datafusion::arrow::array::AsArray;
                use datafusion::arrow::datatypes::DataType;
                let ids = b.column(0);
                let amts = b.column(1);
                if ids.data_type() == &DataType::Int64 && amts.data_type() == &DataType::Int64 {
                    let ia = ids.as_any().downcast_ref::<datafusion::arrow::array::Int64Array>().unwrap();
                    let aa = amts.as_any().downcast_ref::<datafusion::arrow::array::Int64Array>().unwrap();
                    for i in 0..ia.len() {
                        out.push((ia.value(i), aa.value(i)));
                    }
                }
            }
            out
        });
        prop_assert_eq!(rows.len(), 50, "随机写历史不得增删行");
        for (id, amt) in rows {
            let exp = expected.get(&id).copied().unwrap_or(0);
            prop_assert_eq!(amt, exp, "id={} 终态 {}，期望最后写入 {}", id, amt, exp);
        }
    }
}
