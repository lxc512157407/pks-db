//! 线性一致性检测器测试（plan41 谱系 #15 真实现）
//!
//! 两类测试：
//! 1. 检测器自测：已知结果的 histories → 验证算法不永远 yes / no
//! 2. 真并发历史：多线程执行 PksDb op → recorder 采集 → 检测器判定
//!
//! 运行：`cargo test --test linearizability_checker_tests -- --test-threads=2`

#[path = "porcupine_checker.rs"]
mod porcupine;

use porcupine::*;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use pks_db::auth::{Principal, principal_context::scope_with_auth_sync};
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

// ── 检测器自测 ────────────────────────────────────────────────────────

/// 已知可线性化：单线程顺序执行 → 必可线性化。
#[test]
fn checker_single_thread_linearizable() {
    let h = vec![
        Entry {
            client: 0,
            call: 0,
            ret: 10,
            input: KvOp::Insert { key: 1, val: 100 },
            output: KvOut::Ok,
        },
        Entry {
            client: 0,
            call: 15,
            ret: 25,
            input: KvOp::Read { key: 1 },
            output: KvOut::Value(100),
        },
    ];
    assert_eq!(check(&h), Verdict::Linearizable);
}

/// 已知不可线性化：读到自己写入之前的状态（lost update 的一种形式）。
/// 实时序约束：W1(x=1) ret=10 < call(R2) ⇒ R2 必须在 W1 之后读。
/// 但 R2(x=0) 读到旧值 → 不可线性化。
#[test]
fn checker_lost_update_not_linearizable() {
    let h = vec![
        // W1: Insert(1,1) returns Ok at ret=10
        Entry {
            client: 1,
            call: 0,
            ret: 10,
            input: KvOp::Insert { key: 1, val: 1 },
            output: KvOut::Ok,
        },
        // R2: Read(1) returns 0 at ret=25 (should see 1 but sees 0)
        Entry {
            client: 2,
            call: 15,
            ret: 25,
            input: KvOp::Read { key: 1 },
            output: KvOut::Value(0), // 读到初始状态（空表），但 W1 已返回
        },
    ];
    assert!(matches!(check(&h), Verdict::NotLinearizable(_)));
}

/// 已知可线性化：两个客户端交替写入，实时序天然序列化。
#[test]
fn checker_concurrent_writes_linearizable() {
    let h = vec![
        Entry {
            client: 1,
            call: 0,
            ret: 10,
            input: KvOp::Insert { key: 1, val: 10 },
            output: KvOut::Ok,
        },
        Entry {
            client: 2,
            call: 5,
            ret: 15,
            input: KvOp::Insert { key: 2, val: 20 },
            output: KvOut::Ok,
        },
        Entry {
            client: 1,
            call: 20,
            ret: 30,
            input: KvOp::Read { key: 2 },
            output: KvOut::Value(20), // 看到 C2 的写入
        },
    ];
    assert_eq!(check(&h), Verdict::Linearizable);
}

/// 空历史 = 可线性化（无操作即无冲突）。
#[test]
fn checker_empty_linearizable() {
    assert_eq!(check(&[]), Verdict::Linearizable);
}

/// 超过 MAX_HISTORY = Unknown（不假装判定）。
#[test]
fn checker_oversized_unknown() {
    let h: Vec<_> = (0..65)
        .map(|i| Entry {
            client: i,
            call: i as u64 * 10,
            ret: i as u64 * 10 + 5,
            input: KvOp::Insert { key: i as i64, val: i as i64 },
            output: KvOut::Ok,
        })
        .collect();
    assert_eq!(check(&h), Verdict::Unknown);
}

/// 批量插入：原子批成功 → 可线性化。
#[test]
fn checker_batch_insert_linearizable() {
    let h = vec![
        Entry {
            client: 0,
            call: 0,
            ret: 10,
            input: KvOp::InsertBatch {
                rows: vec![(1, 10), (2, 20)],
            },
            output: KvOut::Ok,
        },
        Entry {
            client: 0,
            call: 15,
            ret: 25,
            input: KvOp::Read { key: 1 },
            output: KvOut::Value(10),
        },
    ];
    assert_eq!(check(&h), Verdict::Linearizable);
}

/// 批量插入部分冲突 → 不可线性化。
/// 观测：批 {(1,10),(2,20)} Ok + Insert(1,99) Ok——任何全序下必有一个该报
/// Duplicate（批先=insert 撞 key1；insert 先=批撞 key1），两个都 Ok 自相矛盾。
#[test]
fn checker_batch_conflict_not_linearizable() {
    let h = vec![
        Entry {
            client: 0,
            call: 0,
            ret: 10,
            input: KvOp::InsertBatch {
                rows: vec![(1, 10), (2, 20)],
            },
            output: KvOut::Ok,
        },
        Entry {
            client: 1,
            call: 5,
            ret: 15,
            input: KvOp::Insert { key: 1, val: 99 }, // 与批里的 key=1 冲突
            output: KvOut::Ok, // 矛盾观测：两者不可能都成功
        },
    ];
    assert!(matches!(check(&h), Verdict::NotLinearizable(_)));
}

// ── 真并发历史采集 ─────────────────────────────────────────────────

fn open_db() -> Arc<PksDb> {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let entity = EntityDef {
        table_name: "lin_kv".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "val".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    scope_with_auth_sync(Some(Principal::super_admin("lin-check")), None, || {
        db.create_table(entity).expect("create table");
    });
    db
}

/// 将 KvOp/KvOut 映射到 DsqpRequest/DsqpResponse。
fn exec(db: &PksDb, op: &KvOp) -> KvOut {
    scope_with_auth_sync(Some(Principal::super_admin("lin-check")), None, || {
        match op {
            KvOp::Insert { key, val } => {
                let res = db.execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "lin_kv".into(),
                    data: json!([{ "id": key, "val": val }]),
                    ..Default::default()
                });
                match res {
                    Ok(_) => KvOut::Ok,
                    Err(e) if format!("{e:?}").contains("Duplicate") => KvOut::DuplicateKey,
                    Err(e) => panic!("unexpected insert error: {e:?}"),
                }
            }
            KvOp::Read { key } => {
                let resp = db
                    .execute(&DsqpRequest {
                        operation: DsqpOperation::Select,
                        table: "lin_kv".into(),
                        filters: [("id".into(), json!(key))].into(),
                        ..Default::default()
                    })
                    .expect("select");
                if resp.data.is_empty() {
                    KvOut::NotFound
                } else {
                    let v = resp.data[0]
                        .get("val")
                        .and_then(|x| x.as_i64())
                        .unwrap_or(0);
                    KvOut::Value(v)
                }
            }
            KvOp::InsertBatch { .. } => {
                panic!("InsertBatch not used in concurrent DB tests");
            }
        }
    })
}

/// 真并发写入测试：两线程同时写入**不同** key → 必线性化。
#[test]
fn checker_real_concurrent_insert_different_keys() {
    let db = open_db();
    let recorder = Recorder::new();

    let db1 = db.clone();
    let r1 = recorder.clone();
    let h1 = thread::spawn(move || {
        for i in 0..15 {
            let start = Instant::now();
            let out = exec(&db1, &KvOp::Insert { key: (100 + i) as i64, val: i });
            let end = Instant::now();
            r1.push(1, start, end, KvOp::Insert { key: (100 + i) as i64, val: i }, out);
        }
    });

    let db2 = db.clone();
    let r2 = recorder.clone();
    let h2 = thread::spawn(move || {
        for i in 0..15 {
            let start = Instant::now();
            let out = exec(&db2, &KvOp::Insert { key: (200 + i) as i64, val: i });
            let end = Instant::now();
            r2.push(2, start, end, KvOp::Insert { key: (200 + i) as i64, val: i }, out);
        }
    });

    h1.join().expect("thread1");
    h2.join().expect("thread2");

    let history = recorder.snapshot();
    let verdict = check(&history);
    // 不同 key 无冲突，必可线性化
    assert_eq!(verdict, Verdict::Linearizable);
}

/// 真并发写入测试：两线程同时写入**相同** key → 期望恰好一个 Ok、一个 DuplicateKey。
/// 若两个都成功 → 原子性违反（检测器会判 NotLinearizable）。
#[test]
fn checker_real_concurrent_insert_same_key() {
    let db = open_db();
    let recorder = Recorder::new();

    let db1 = db.clone();
    let r1 = recorder.clone();
    let h1 = thread::spawn(move || {
        for round in 0..15 {
            let key = 1000 + round; // 每轮不同的 key，避免与上轮冲突
            let start = Instant::now();
            let out = exec(&db1, &KvOp::Insert { key, val: 1 });
            let end = Instant::now();
            r1.push(1, start, end, KvOp::Insert { key, val: 1 }, out);
        }
    });

    let db2 = db.clone();
    let r2 = recorder.clone();
    let h2 = thread::spawn(move || {
        for round in 0..15 {
            let key = 1000 + round; // 与线程 1 相同 key
            let start = Instant::now();
            let out = exec(&db2, &KvOp::Insert { key, val: 2 });
            let end = Instant::now();
            r2.push(2, start, end, KvOp::Insert { key, val: 2 }, out);
        }
    });

    h1.join().expect("thread1");
    h2.join().expect("thread2");

    let history = recorder.snapshot();
    let verdict = check(&history);
    // 每轮恰好一个 Ok 一个 DuplicateKey → 可线性化
    // 若都成功 → NotLinearizable（原子性违反）
    assert_eq!(verdict, Verdict::Linearizable);
}

/// 真并发读写交替测试：预置行（录进历史），两线程交替 insert/read。
/// 读必须看到 insert 后的值（实时序约束）。
#[test]
fn checker_real_concurrent_insert_read_interleave() {
    let db = open_db();
    let recorder = Recorder::new();

    // 预置：id=1, val=0 —— 必须录进历史供模型重放
    {
        let start = Instant::now();
        let out = exec(&db, &KvOp::Insert { key: 1, val: 0 });
        let end = Instant::now();
        recorder.push(0, start, end, KvOp::Insert { key: 1, val: 0 }, out);
    }

    let db1 = db.clone();
    let r1 = recorder.clone();
    let h1 = thread::spawn(move || {
        for i in 1..=10 {
            let start = Instant::now();
            let out = exec(&db1, &KvOp::Insert { key: 1, val: i }); // 同一 key 重复
            let end = Instant::now();
            r1.push(1, start, end, KvOp::Insert { key: 1, val: i }, out);
        }
    });

    let db2 = db.clone();
    let r2 = recorder.clone();
    let h2 = thread::spawn(move || {
        for _ in 0..10 {
            let start = Instant::now();
            let out = exec(&db2, &KvOp::Read { key: 1 });
            let end = Instant::now();
            r2.push(2, start, end, KvOp::Read { key: 1 }, out);
        }
    });

    h1.join().expect("thread1");
    h2.join().expect("thread2");

    let history = recorder.snapshot();
    let verdict = check(&history);
    // RC + 原子写入：所有 insert 立即可见 → 交替读写必线性化
    assert_eq!(verdict, Verdict::Linearizable);
}
