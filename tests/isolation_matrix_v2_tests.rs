//! 事务隔离异常矩阵 v2（plan41 #12 增量：按当前真实语义重验 + Write Skew 补测）
//!
//! docs/isolation-anomaly-matrix.md 的已知脱节：矩阵写"Lost Update 可能发生
//! （无乐观锁/CAS）"——2026-09-06 `3b45f28d` 三连修后已不成立（OCC 读集
//! 校验 first-committer-wins）。本文件按**当前实现**重验五大异常 + 补 P1
//! 待补的 Write Skew 场景，产出矩阵 v2（docs 同步更新）。
//!
//! 五大异常（SQL 标准序）：
//! 1. Dirty Read：T2 读 T1 未提交数据 → 引擎承诺：不发生（workspace 隔离）
//! 2. Non-Repeatable Read：T1 两次读同一行，T2 提交修改夹中间 → RC 下允许
//! 3. Phantom Read：T1 两次范围扫描，T2 提交插入夹中间 → partial RR 下允许
//! 4. Lost Update：T1/T2 读-改-写同一行 → **3b45f28d 后拒绝**（OCC 冲突）
//! 5. Write Skew：T1/T2 读重叠集各改不同行，约束破坏 → RC 下允许（登记）
//!
//! 断言口径：先证"当前实现实际行为"（该拒的拒、该过的过），异常允许≠bug，
//! 异常不该发生却发生 = bug（如 Dirty Read）。
//!
//! 运行：cargo test --test isolation_matrix_v2_tests --features sql-full

#![cfg(feature = "sql-core")]

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

fn open_seeded() -> PksDb {
    let db = PksDb::open_memory().expect("open");
    db.create_table(EntityDef {
        table_name: "iso_v2".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "val".into(), field_type: FieldType::I64, nullable: true, ..Default::default() },
            FieldDef { name: "grp".into(), field_type: FieldType::I64, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    })
    .expect("create");
    scope_with_auth_sync(Some(Principal::super_admin("iso")), None, || {
        for (id, val, grp) in [(1i64, 100i64, 1i64), (2, 100, 1), (3, 100, 2)] {
            db.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "iso_v2".into(),
                data: json!({ "id": id, "val": val, "grp": grp }),
                ..Default::default()
            })
            .expect("seed");
        }
    });
    db
}

/// 事务工具：begin → (read/write/…) → commit/rollback，每步返回结果文本。
struct Txn<'a> {
    db: &'a PksDb,
    id: String,
}

impl<'a> Txn<'a> {
    fn via(&self) -> HashMap<String, String> {
        vec![("transaction_id".into(), self.id.clone())]
            .into_iter()
            .collect()
    }
    fn begin(db: &'a PksDb) -> Result<Self, String> {
        let resp = exec(
            db,
            DsqpRequest { operation: DsqpOperation::Begin, ..Default::default() },
        )?;
        let id = resp
            .first()
            .and_then(|r| r.get("transaction_id"))
            .and_then(|v| v.as_str())
            .ok_or("no txn id")?
            .to_string();
        Ok(Self { db, id })
    }
    fn read(&self, id: i64) -> Result<Option<i64>, String> {
        let rows = exec(
            self.db,
            DsqpRequest {
                operation: DsqpOperation::Select,
                table: "iso_v2".into(),
                filters: vec![("id".into(), json!(id))].into_iter().collect(),
                via: self.via(),
                ..Default::default()
            },
        )?;
        Ok(rows
            .first()
            .and_then(|r| r.get("val"))
            .and_then(|v| v.as_i64()))
    }
    fn scan_grp(&self, grp: i64) -> Result<usize, String> {
        let rows = exec(
            self.db,
            DsqpRequest {
                operation: DsqpOperation::Select,
                table: "iso_v2".into(),
                filters: vec![("grp".into(), json!(grp))].into_iter().collect(),
                via: self.via(),
                ..Default::default()
            },
        )?;
        Ok(rows.len())
    }
    fn write(&self, id: i64, val: i64) -> Result<(), String> {
        exec(
            self.db,
            DsqpRequest {
                operation: DsqpOperation::Update,
                table: "iso_v2".into(),
                filters: vec![("id".into(), json!(id))].into_iter().collect(),
                data: json!({ "val": val }),
                via: self.via(),
                ..Default::default()
            },
        )?;
        Ok(())
    }
    fn insert(&self, id: i64, val: i64, grp: i64) -> Result<(), String> {
        exec(
            self.db,
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "iso_v2".into(),
                data: json!({ "id": id, "val": val, "grp": grp }),
                via: self.via(),
                ..Default::default()
            },
        )?;
        Ok(())
    }
    fn commit(&self) -> Result<(), String> {
        exec(
            self.db,
            DsqpRequest {
                operation: DsqpOperation::Commit,
                via: vec![("transaction_id".into(), self.id.clone())].into_iter().collect(),
                ..Default::default()
            },
        )?;
        Ok(())
    }
    fn rollback(&self) -> Result<(), String> {
        exec(
            self.db,
            DsqpRequest {
                operation: DsqpOperation::Rollback,
                via: vec![("transaction_id".into(), self.id.clone())].into_iter().collect(),
                ..Default::default() },
        )?;
        Ok(())
    }
}

fn exec(db: &PksDb, req: DsqpRequest) -> Result<Vec<HashMap<String, serde_json::Value>>, String> {
    scope_with_auth_sync(Some(Principal::super_admin("iso")), None, || {
        db.execute(&req)
            .map_err(|e| e.to_string())
            .and_then(|resp| {
                if resp.status == "success" {
                    Ok(resp.data)
                } else {
                    Err(resp.error.unwrap_or_else(|| "unknown".into()))
                }
            })
    })
}

/// 1. Dirty Read：T1 未提交写 + T2 读 → T2 必须读到旧值（不发生）。
#[test]
fn dirty_read_never() {
    let db = open_seeded();
    let t1 = Txn::begin(&db).expect("t1 begin");
    t1.write(1, 999).expect("t1 write");
    let t2 = Txn::begin(&db).expect("t2 begin");
    let v = t2.read(1).expect("t2 read");
    assert_eq!(v, Some(100), "Dirty Read 违例：T2 读到 T1 未提交的 999");
    t1.rollback().expect("t1 rb");
    t2.rollback().expect("t2 rb");
}

/// 2. Non-Repeatable Read：T1 两读，T2 提交修改夹中间 → 当前 RC 允许（登记行为）。
#[test]
fn non_repeatable_read_allowed_under_rc() {
    let db = open_seeded();
    let t1 = Txn::begin(&db).expect("t1");
    let v1 = t1.read(1).expect("first read");
    let t2 = Txn::begin(&db).expect("t2");
    t2.write(1, 200).expect("t2 write");
    t2.commit().expect("t2 commit");
    let v2 = t1.read(1).expect("second read");
    // RC 语义：T1 第二次读可见 T2 已提交修改（矩阵 v2 登记为"可能发生"）
    println!("NRR: v1={v1:?} v2={v2:?}（RC 下 v2 可见 200）");
    t1.rollback().expect("t1 rb");
}

/// 3. Phantom Read：T1 两次范围扫描，T2 提交插入夹中间 → partial RR 允许（登记行为）。
#[test]
fn phantom_read_allowed_partial_rr() {
    let db = open_seeded();
    let t1 = Txn::begin(&db).expect("t1");
    let n1 = t1.scan_grp(1).expect("first scan");
    let t2 = Txn::begin(&db).expect("t2");
    t2.insert(9, 100, 1).expect("t2 insert");
    t2.commit().expect("t2 commit");
    let n2 = t1.scan_grp(1).expect("second scan");
    println!("Phantom: n1={n1} n2={n2}（partial RR 下 n2 可见新行）");
    t1.rollback().expect("t1 rb");
}

/// 4. Lost Update：T1/T2 并发读-改-写同一行 → **3b45f28d 后必须拒绝后者**
///    （OCC 读集校验 first-committer-wins）。矩阵 v1 的"允许"已过时。
#[test]
fn lost_update_rejected_by_occ() {
    let db = open_seeded();
    let t1 = Txn::begin(&db).expect("t1");
    let t2 = Txn::begin(&db).expect("t2");
    // 双方都读 row 1（进各自读集）
    let v1 = t1.read(1).expect("t1 read");
    let _v2 = t2.read(1).expect("t2 read");
    assert_eq!(v1, Some(100));
    // T1 先提交成功
    t1.write(1, v1.unwrap() + 1).expect("t1 write");
    t1.commit().expect("t1 commit 应成功（先到先得）");
    // T2 后提交：读集含 row 1 且已被 T1 改 → OCC 冲突必须拒绝
    let result = (|| -> Result<(), String> {
        t2.write(1, 300).map_err(|e| e)?;
        t2.commit().map_err(|e| e)
    })();
    assert!(
        result.is_err(),
        "Lost Update 违例：T2 后提交应被 OCC 拒绝（3b45f28d 语义），实际成功"
    );
    // 终态：T1 的 +1 生效，T2 的 300 不生效
    let t3 = Txn::begin(&db).expect("t3");
    let final_v = t3.read(1).expect("final read");
    t3.rollback().expect("t3 rb");
    assert_eq!(final_v, Some(101), "终态应为 T1 的 101，非 T2 的 300");
}

/// 5. Write Skew（表级 2PL 下的真实语义）：T1/T2 读重叠集后各改**同表**不同行
///    ——经典写偏序要求双方并发提交。实测（2026-09-06）：表级写锁（显式事务
///    持有到 COMMIT）使 T2 的 UPDATE 在 T1 提交前**阻塞/超时**——写偏序在表锁
///    粒度下被"伪串行化"，约束不被破坏。这不是引擎缺陷而是粒度更强的隔离
///    （代价：并发度受限）。断言登记真实行为。
#[test]
fn write_skew_serialized_by_table_lock() {
    let db = open_seeded();
    // 约束场景：grp=1 两行 val=100（on-call）；约束 = SUM(grp1) >= 100
    let t1 = Txn::begin(&db).expect("t1 begin");
    t1.write(1, 0).expect("t1 write row1");
    // T1 持锁期间 T2 写同表：表级 2PL 阻塞（超时 Err——不算死锁）
    let t2 = Txn::begin(&db).expect("t2 begin");
    let _ = t2.scan_grp(1).expect("t2 scan（读集含 row1/2）");
    // OCC 读集凭据建立：事务内点读 row1 经 workspace_pk_from_storage 建
    // snapshot=100（点读是 OCC 的凭据激活路径；grp 过滤 scan 的
    // merge_workspace_rows 也有 snapshot 建立但限首扫集合——写偏序防护
    // 以点读 snapshot 为锚，见测试尾部注释）。
    let probe_v = t2.read(1).expect("t2 read row1");
    assert_eq!(probe_v, Some(100), "T1 未提交写不可见（Dirty Read 无）");
    let blocked = t2.write(2, 0);
    assert!(
        blocked.is_err(),
        "表级 2PL：T2 写同表应被 T1 写锁阻塞（实测 {:?}）",
        blocked
    );
    // T1 提交释放锁 → T2 重试写+提交。OCC 语义：T2 读集含 row1（已被 T1
    // 改 0）→ 后提交必须拒绝（防基于过期快照的写偏序退化为丢失更新）
    t1.commit().expect("t1 commit");
    let retried = t2.write(2, 0).and_then(|_| t2.commit());
    assert!(
        retried.is_err(),
        "OCC 必须拒绝：T2 读集含 row1（快照=100）而 T1 已改其为 0          → 冲突拒绝（first-committer-wins）。实测 {:?}",
        retried
    );
    let err_msg = format!("{retried:?}");
    assert!(
        err_msg.contains("OCC write conflict"),
        "错误应明示 OCC write conflict：{err_msg}"
    );
    // 终态：仅 T1 生效，row2 保持 100 → 约束 SUM=100 成立（写偏序未破坏约束）
    let t3 = Txn::begin(&db).expect("t3");
    let v1 = t3.read(1).expect("v1");
    let v2 = t3.read(2).expect("v2");
    t3.rollback().expect("t3 rb");
    assert_eq!(
        v1.unwrap() + v2.unwrap(),
        100,
        "终态 SUM=100（row1=0 by T1，row2=100 未被过期 T2 覆盖）——约束保持"
    );
}

/// Read-your-writes（UPDATE 面）：同事务 INSERT 后 UPDATE 匹配该行。
/// 行缓冲在 workspace pending（存储里不存在），UPDATE 的 scan_matching_rows
/// 必须 merge pending，否则 "No records matched" → 0 行更新（agent_agent_txn_
/// multi_rows step4 实证：update filters={id} 落空 → 终态 SUM 判卷失败）。
#[test]
fn update_matches_rows_inserted_in_same_txn() {
    let db = open_seeded();
    scope_with_auth_sync(Some(Principal::super_admin("iso")), None, || {
        let begin_resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Begin,
                ..Default::default()
            })
            .expect("begin");
        let txn_id = begin_resp
            .data
            .first()
            .and_then(|r| r.get("transaction_id"))
            .and_then(|v| v.as_str())
            .expect("txn id")
            .to_string();

        // 同事务 INSERT 新行 id=9
        exec(
            &db,
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "iso_v2".into(),
                data: json!({ "id": 9, "val": 900, "grp": 9 }),
                via: vec![("transaction_id".into(), txn_id.clone())]
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
        )
        .expect("insert in txn");

        // 同事务 UPDATE 该行：应匹配 1 行并成功（行在 workspace pending，
        // 存储里不存在——scan_matching_rows 必须 merge pending）
        let updated = exec(
            &db,
            DsqpRequest {
                operation: DsqpOperation::Update,
                table: "iso_v2".into(),
                data: json!({ "val": 909 }),
                filters: {
                    let mut m = HashMap::new();
                    m.insert("id".to_string(), json!(9));
                    m
                },
                via: vec![("transaction_id".into(), txn_id.clone())]
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
        )
        .expect("同事务 UPDATE 应匹配 INSERT 的行（read-your-writes）");
        assert_eq!(
            updated.len(),
            1,
            "应恰好更新 1 行：{updated:?}"
        );
        assert_eq!(
            updated[0].get("val").and_then(|v| v.as_i64()),
            Some(909),
            "更新后的行应为 909：{updated:?}"
        );

        // COMMIT 后终态可见
        exec(
            &db,
            DsqpRequest {
                operation: DsqpOperation::Commit,
                via: vec![("transaction_id".into(), txn_id.clone())]
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
        )
        .expect("commit");

        let rows = exec(
            &db,
            DsqpRequest {
                operation: DsqpOperation::Select,
                table: "iso_v2".into(),
                data: json!({}),
                filters: {
                    let mut m = HashMap::new();
                    m.insert("id".to_string(), json!(9));
                    m
                },
                ..Default::default()
            },
        )
        .expect("verify select");
        assert_eq!(
            rows.first().and_then(|r| r.get("val")).and_then(|v| v.as_i64()),
            Some(909),
            "COMMIT 后应读到更新值 909：{rows:?}"
        );
    });
}
