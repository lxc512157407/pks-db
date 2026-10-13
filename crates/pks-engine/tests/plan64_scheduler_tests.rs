//! plan64：[snapshot] 调度器装配 e2e（engine 面）。
//!
//! 覆盖五提交里唯一零覆盖的新装配路径：
//! `PksConfig.snapshot` → `with_pks_config` → `build()` 末
//! `start_auto_snapshot_if_enabled` 起后台线程 → 周期全库采集。
//! interval_secs=1 短轮次观测；超时兜底防 CI 挂死（测观测结果，不测线程）。
//!
//! async 桥：dev-deps 的 tokio 无 macros（`#[tokio::test]` 不可用），
//! 手建 minimal runtime（rt 特性足够）block_on 桥 PksDb 异步面。

use pks_engine::engine::{PksDb, PksDbBuilder};
use pks_engine::entity::{EntityDef, FieldDef, FieldType};

fn users_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn insert(db: &PksDb, id: i64, name: &str) {
    use pks_engine::auth::Principal;
    use pks_engine::auth::principal_context::scope_with_auth_sync;
    use pks_engine::protocol::{DsqpOperation, DsqpRequest};
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: serde_json::json!({"id": id, "name": name}),
        ..Default::default()
    };
    let resp = scope_with_auth_sync(Some(Principal::super_admin("sched-test")), None, || {
        db.execute(&req)
    })
    .expect("insert");
    assert_eq!(resp.status, "success", "{:?}", resp.error);
}

fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("tokio runtime")
        .block_on(fut)
}

/// enabled=true + interval_secs=1：build 后线程应在数秒内采集出带水位的代。
#[test]
fn snapshot_scheduler_collects_generations() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = pks_engine::config::PksConfig::default();
    cfg.snapshot.enabled = true;
    cfg.snapshot.interval_secs = 1;
    cfg.snapshot.retention = 0; // 0 = 不裁（本测只验采集）

    let db = PksDbBuilder::persistent(dir.path().join("sched"))
        .with_pks_config(cfg)
        .build()
        .expect("build");
    db.create_table(users_entity()).expect("create_table");
    insert(&db, 1, "Alice");

    // 轮询等待调度线程首采（interval=1s + 采集耗时，10s 上限 CI 兜底）
    let mut generations = Vec::new();
    for _ in 0..100 {
        generations = block_on(db.snapshot_generations("users")).expect("gens");
        if !generations.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        !generations.is_empty(),
        "调度器应在 10s 内采集出至少一代"
    );
    assert!(
        generations[0].commit_watermark.is_some(),
        "调度器采集的代带 commit 水位（commit_ts 轴可用）"
    );
}

/// enabled=false（默认）：build 不装调度器，长时间无代（防误装回归）。
#[test]
fn snapshot_scheduler_disabled_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let db = PksDbBuilder::persistent(dir.path().join("nosched"))
        .build()
        .expect("build");
    db.create_table(users_entity()).expect("create_table");
    insert(&db, 1, "Alice");

    std::thread::sleep(std::time::Duration::from_millis(1500));
    let gens = block_on(db.snapshot_generations("users")).expect("gens");
    assert!(gens.is_empty(), "默认关：不装调度器，无自动代");
}
