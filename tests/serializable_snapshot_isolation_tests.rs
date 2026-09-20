//! 事务隔离级别骨架 + 当前实现（Read Committed + 部分 Repeatable Read）属性验证
//!
//! 依据：
//! - docs/isolation-level-declaration.md
//! - docs/isolation-anomaly-matrix.md
//!
//! 先证“当前实现实际行为”，不强求 Serializable。
//! porcupine 式历史检测器骨架已留位（serializable_history_check 等），
//! 当前实现允许幻读 + 丢失更新，检测器只记录不阻断。
//! **2026-09-02 真实现已落地**：tests/porcupine_checker.rs（Wing-Gong 区间
//! 回溯 + 记忆化）+ tests/linearizability_checker_tests.rs（检测器自测 +
//! 真并发历史 10 条全绿）。本文件的 stub 保留作历史脉络，新断言去那边。
//!
//! 注意：当前测试 API 为同步单次 db.execute()，每次调用自动提交（auto-commit）。
//! 因此“同一事务内多次读”在当前 API 下无法直接用同一 snapshot 验证；
//! 以下测试改为验证 auto-commit 边界下的隔离属性（RC 语义）。

use pks_db::auth::{principal_context::scope_with_auth_sync, Principal};
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

// ── helpers ───────────────────────────────────────────────────────────────

fn open() -> Arc<PksDb> {
    let db = PksDb::open_memory().expect("open_memory");
    let _ = db.create_table(entity());
    Arc::new(db)
}

fn entity() -> EntityDef {
    EntityDef {
        table_name: "iso_t".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn ins(id: i64, v: i64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "iso_t".into(),
        data: json!({"id": id, "v": v}),
        ..Default::default()
    }
}

fn sel() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "iso_t".into(),
        ..Default::default()
    }
}

fn upd(id: i64, v: i64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Update,
        table: "iso_t".into(),
        data: json!({"v": v}),
        filters: [("id".into(), json!(id))].into(),
        ..Default::default()
    }
}

fn run(db: &PksDb, req: &DsqpRequest) -> pks_db::protocol::DsqpResponse {
    scope_with_auth_sync(Some(Principal::super_admin("iso-test")), None, || {
        db.execute(req).expect("execute")
    })
}

fn rows(db: &PksDb) -> Vec<HashMap<String, serde_json::Value>> {
    run(db, &sel()).data
}

fn row0v(db: &PksDb) -> i64 {
    rows(db)[0].get("v").and_then(|x| x.as_i64()).expect("v")
}

// ── 1 脏读（当前实现不允许：写缓冲不进存储，auto-commit 才可见）────────────

#[test]
fn dirty_read_committed_visible_after_commit() {
    let db = open();
    // T1: insert(1,10) auto-commit
    run(&db, &ins(1, 10));
    // T2: 读同 key → 应看到 10（已提交数据对 RC 必可见）
    let v = row0v(&db);
    assert_eq!(v, 10, "RC: 已提交写必可见");
}

#[test]
fn dirty_read_duplicate_key_rejected() {
    let db = open();
    run(&db, &ins(1, 10));
    // 同 key 再次插入 → 主键冲突报错（证明第一次已提交落地，非幽灵）
    let resp: Result<pks_db::protocol::DsqpResponse, _> = scope_with_auth_sync(
        Some(Principal::super_admin("iso-test")),
        None,
        || db.execute(&ins(1, 999)),
    );
    assert!(
        resp.is_err(),
        "主键重复应报错，证明首次 insert 已持久化，实际却成功"
    );
    if let Err(e) = resp {
        assert!(
            format!("{e:?}").contains("Duplicate"),
            "错误应为 DuplicateKey，实际: {e:?}"
        );
    }
}

// ── 2 不可重复读（auto-commit 每次新 snapshot，RC 下后写可见）────────────

#[test]
fn non_repeatable_read_new_commit_visible_in_next_snapshot() {
    let db = open();
    run(&db, &ins(1, 10));

    // snapshot A
    let v1 = row0v(&db);

    // 另一事务更新并提交
    run(&db, &upd(1, 20));

    // snapshot B（auto-commit 新事务，新 snapshot）
    let v2 = row0v(&db);

    // RC 语义：已提交更新在下一 snapshot 可见 → 非可重复读（符合 RC）
    assert_eq!(v1, 10, "RC snapshot A 初始值");
    assert_eq!(v2, 20, "RC snapshot B 看到已提交更新");
    assert_ne!(v1, v2, "RC 允许不可重复读（两次 snapshot 时间点不同）");
}

// ── 3 幻读（当前实现允许；记录为预期行为）────────────────────────────────

#[test]
fn phantom_read_new_row_visible_after_commit() {
    let db = open();
    run(&db, &ins(1, 10));

    let n_before = rows(&db).len();

    // 模拟 T2 插入新行
    run(&db, &ins(2, 20));

    let n_after = rows(&db).len();
    assert_eq!(n_after, n_before + 1, "幻读：新插入提交后应可见");
}

// ── 4 丢失更新（当前实现 last-write-wins，允许发生）──────────────────────

#[test]
fn lost_update_last_write_wins() {
    let db = open();
    run(&db, &ins(1, 0));

    // 两条并发更新路径依次执行（无 CAS/校验）
    run(&db, &upd(1, 10));
    run(&db, &upd(1, 20));

    let final_v = row0v(&db);
    assert!(
        final_v == 10 || final_v == 20,
        "丢失更新：last-write-wins 最终值应为 10 或 20，实际 {final_v}"
    );
}

// ── 5 porcupine 式可串行化检测器骨架（当前实现必记违例）──────────────────
//
// 两连接交错历史 H = <W1(x), R2(x), W2(x), R1(x)>，
// 在 Serializable 下不允许；SI/RR 下允许（取决于具体历史）。
// 本骨架只记录，不强断言（当前实现未声明 Serializable）。

#[test]
fn serializable_history_check_stub() {
    let db = open();
    run(&db, &ins(1, 0));

    // 构造历史（简化版：同一连接顺序执行，仅记录）
    let h: Vec<(&'static str, i64, i64)> = vec![
        ("W1", 1, 10),
        ("R2", 1, 10),
        ("W2", 1, 20),
        ("R1", 1, 20),
    ];

    // 占位：后续替换为真检测器（如 porcupine 内联实现）后在此断言
    // 当前只验 history 可重现 + 无 panic。
    for (op, id, _v) in h {
        if op.starts_with('W') {
            run(&db, &upd(id, _v));
        } else {
            let _ = rows(&db);
        }
    }
}
