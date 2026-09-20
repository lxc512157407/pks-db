//! F1（testhub e2e 20260904 报告）回归测试：auto_id 高水位回退 → DUPLICATE_KEY 自愈。
//!
//! 黑盒复现生产 testhub 同路径（不访问引擎内部）：
//! 1. 建表时 auto_id.dat 落盘（计数器=1）；此后 insert 只推内存计数器，从不落盘
//! 2. 3 次 auto-id insert（key 1..=3）后进程退出——auto_id.dat 仍停留在 1
//!    （与硬杀同语义：group-commit WAL 落盘了数据，auto_id 高水位没落）
//! 3. reopen：auto_id.dat 存在 → recover_from_disk 走快路径跳过全表扫描 → 计数器=1，
//!    而存储经 WAL 重放已有 key 1..=3
//! 4. 再 insert：next_auto_id 返回 1 撞 DUPLICATE_KEY
//!    —— 修复前：整个请求 Err（单次上报 test_runs 行丢失，e2e 三轮复现 key 12/17/9）
//!    —— 修复后：heal_auto_id_on_collision 扫表推高计数器 + 分配新键 + 落盘，请求成功
//! 5. 第三次 reopen：自愈已刷新 auto_id.dat，首个 insert 成功（并发残余下可能内部
//!    再自愈一轮，但对请求方不可见、不失败）
//!
//! 表形态同 test_runs：String 主键（run_id）——存储 key 实际取自 per-table auto_id，
//! 正是 e2e 中撞 DUPLICATE_KEY 的路径（i64 主键走用户值不受计数器回退影响）。

use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::auth::{Principal, principal_context::scope_with_auth_sync};
use serde_json::json;

/// F1 后 RBAC fail-closed：DML 需行级身份（与 concurrency_pk_toctou_tests 同模式）。
fn with_super_admin<F: FnOnce()>(f: F) {
    scope_with_auth_sync(Some(Principal::super_admin("auto-id-heal-test")), None, f)
}

fn heal_entity() -> EntityDef {
    EntityDef {
        table_name: "heal_runs".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "run_id".to_string(),
            field_type: FieldType::String,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn ins(rid: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "heal_runs".to_string(),
        data: json!({ "run_id": rid }),
        ..Default::default()
    }
}

fn row_count(db: &PksDb) -> usize {
    db.storage().scan("heal_runs").expect("scan").len()
}

#[test]
fn auto_id_regression_after_stale_dat_self_heals() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().to_path_buf();

    // 阶段 1：建表（auto_id.dat 落盘，计数器=1）+ 3 次 insert（计数器→3，不落盘）
    {
        let db = PksDb::open_path(&dir).expect("open 1");
        with_super_admin(|| {
            db.create_table(heal_entity()).expect("create_table");
            for i in 0..3 {
                db.execute(&ins(&format!("seed-{i}"))).expect("seed insert");
            }
        });
        assert_eq!(row_count(&db), 3);
    } // drop：无 DDL，auto_id.dat 停留在 1（同硬杀后的 stale 语义）

    // 阶段 2：reopen（stale auto_id.dat=1 → 快路径恢复，计数器回退）→ insert 自愈
    {
        let db = PksDb::open_path(&dir).expect("open 2");
        with_super_admin(|| {
            // 修复前此处返回 Err(DuplicateKey ...)——修复后自愈换新键成功
            let resp = db
                .execute(&ins("after-reopen"))
                .expect("collision insert must self-heal, not DuplicateKey");
            assert!(
                resp.error.is_none(),
                "自愈路径不应返回 error: {:?}",
                resp.error
            );
            db.execute(&ins("post-heal")).expect("post-heal insert");
        });
        assert_eq!(row_count(&db), 5, "3 种子 + 2 新行，无覆盖丢失");
    }

    // 阶段 3：再 reopen——自愈已刷新 auto_id.dat，首个 insert 直接成功（不失败）
    {
        let db = PksDb::open_path(&dir).expect("open 3");
        with_super_admin(|| {
            db.execute(&ins("third-open"))
                .expect("insert after healed auto_id.dat");
        });
        assert_eq!(row_count(&db), 6);
    }
}
