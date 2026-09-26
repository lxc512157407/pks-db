use super::*;



fn db() -> PksDb {

    PksDb::open_memory().unwrap()

}



fn version(vid: &str, target: &str) -> MigrationVersion {

    MigrationVersion {

        version_id: vid.into(),

        task_id: format!("task_{vid}"),

        target_table: target.into(),

        source: "/tmp/src.csv".into(),

        write_mode: "append".into(),

        rows_processed: 3,

        rows_skipped: 0,

        created_at: "2026-09-17T00:00:00Z".into(),

        rollback_script: None,

        note: None,

        status: VersionStatus::Active,

        key_range_min: None,

        key_range_max: None,

    }

}



fn seed_rows(db: &PksDb, table: &str, keys: &[i64]) {

    let entity = crate::entity::EntityDef {

        table_name: table.into(),

        fields: vec![crate::entity::FieldDef {

            name: "id".into(),

            field_type: crate::entity::FieldType::I64,

            primary_key: true,

            ..Default::default()

        }],

        ..Default::default()

    };

    db.create_table(entity).unwrap();

    for k in keys {

        db.storage()

            .replace_binary(table, *k, &[crate::storage::pks_backend::CompactValue::I64(*k)])

            .unwrap();

    }

}



#[test]

fn version_create_get_list_roundtrip() {

    let d = db();

    create_version(&d, &version("v1", "orders")).unwrap();

    let got = get_version(&d, "v1").unwrap().unwrap();

    assert_eq!(got.target_table, "orders");

    assert_eq!(got.status, VersionStatus::Active);

    assert!(get_version(&d, "ghost").unwrap().is_none(), "未知版本 None");

    // list 按表过滤

    create_version(&d, &version("v2", "orders")).unwrap();

    create_version(&d, &version("v3", "users")).unwrap();

    assert_eq!(list_versions(&d, "orders").unwrap().len(), 2);

    assert_eq!(list_versions(&d, "users").unwrap().len(), 1);

}



#[tokio::test]

async fn rollback_precise_key_range_deletes_only_imported() {

    let d = db();

    let ctx = crate::datafusion::PksSessionContext::new(&d);

    seed_rows(&d, "rk", &[1, 2, 3, 7, 8]);

    let mut v = version("vr", "rk");

    // 本次导入 key 2..=3（1/7/8 是历史数据）

    v.key_range_min = Some(2);

    v.key_range_max = Some(3);

    create_version(&d, &v).unwrap();



    let result = rollback_version(&d, &ctx, "vr").await.unwrap();

    assert!(result.executed, "{})", result.message);

    let s = d.storage();

    assert!(s.get("rk", 2).unwrap().is_none(), "导入 key 2 已删");

    assert!(s.get("rk", 3).unwrap().is_none(), "导入 key 3 已删");

    assert!(s.get("rk", 1).unwrap().is_some(), "历史 key 1 不受影响");

    assert!(s.get("rk", 7).unwrap().is_some(), "历史 key 7 不受影响");

    // 状态置 RolledBack

    assert_eq!(get_version(&d, "vr").unwrap().unwrap().status, VersionStatus::RolledBack);

}



#[tokio::test]

async fn rollback_twice_rejected_terminal() {

    let d = db();

    let ctx = crate::datafusion::PksSessionContext::new(&d);

    seed_rows(&d, "rt", &[1]);

    let mut v = version("vt", "rt");

    v.key_range_min = Some(1);

    v.key_range_max = Some(1);

    create_version(&d, &v).unwrap();

    let first = rollback_version(&d, &ctx, "vt").await.unwrap();

    assert!(first.executed);

    let second = rollback_version(&d, &ctx, "vt").await.unwrap();

    assert!(!second.executed, "终态防重复回滚");

    assert!(second.message.contains("already rolled back"));

}



#[tokio::test]

async fn rollback_no_info_executed_false() {

    let d = db();

    let ctx = crate::datafusion::PksSessionContext::new(&d);

    let v = version("vn", "no_table"); // 无 key 区间无脚本

    create_version(&d, &v).unwrap();

    let r = rollback_version(&d, &ctx, "vn").await.unwrap();

    assert!(!r.executed);

    assert!(r.message.contains("no recorded key range"));

}



#[tokio::test]

async fn rollback_oversized_range_refused() {

    let d = db();

    let ctx = crate::datafusion::PksSessionContext::new(&d);

    let mut v = version("vo", "t");

    v.key_range_min = Some(0);

    v.key_range_max = Some(20_000_000); // span 超过 1千万上限

    create_version(&d, &v).unwrap();

    let r = rollback_version(&d, &ctx, "vo").await.unwrap();

    assert!(!r.executed, "异常大区间拒绝（防误删全表）");

    assert!(r.message.contains("too large"));

}



#[tokio::test]

async fn rollback_nonexistent_version_executed_false() {

    let d = db();

    let ctx = crate::datafusion::PksSessionContext::new(&d);

    let r = rollback_version(&d, &ctx, "ghost_v").await.unwrap();

    assert!(!r.executed);

    assert!(r.message.contains("does not exist"));

}



#[test]

fn set_task_total_rows_updates_field() {

    let d = db();

    let t = MigrationTask::perf_defaults("tt_total", "s", "t");

    create_task(&d, &t).unwrap();

    set_task_total_rows(&d, "tt_total", 555).unwrap();

    assert_eq!(get_task(&d, "tt_total").unwrap().unwrap().total_rows, 555);

    // 未知任务报错

    assert!(set_task_total_rows(&d, "nope", 1).is_err());

}



#[test]

fn generate_task_id_unique_across_calls() {

    let a = generate_task_id();

    let b = generate_task_id();

    assert_ne!(a, b, "计数器防并发碰撞");

    assert!(a.starts_with("task_"));

}



#[tokio::test]

async fn rollback_key_gap_skips_missing_keys() {

    // 降级逐行写入场景：区间内部分 key 不存在（被跳过）——计数只含真实删除

    let d = db();

    let ctx = crate::datafusion::PksSessionContext::new(&d);

    seed_rows(&d, "rg", &[5, 9]); // 6/7/8 不存在

    let mut v = version("vg", "rg");

    v.key_range_min = Some(5);

    v.key_range_max = Some(9);

    create_version(&d, &v).unwrap();

    let r = rollback_version(&d, &ctx, "vg").await.unwrap();

    assert!(r.executed);

    assert!(r.message.contains("2 rows deleted"), "{}", r.message);

    assert!(d.storage().get("rg", 5).unwrap().is_none());

    assert!(d.storage().get("rg", 9).unwrap().is_none());

}

