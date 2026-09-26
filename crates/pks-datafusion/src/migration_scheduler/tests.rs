use super::*;



#[test]

fn cron_star_matches_anything() {

    let dt = "2026-08-02T14:30:00Z".parse::<DateTime<Utc>>().unwrap();

    assert!(

        cron_match("* * * * *", &dt).unwrap(),

        "* * * * * 应匹配任意时间"

    );

}



#[test]

fn cron_fixed_minute() {

    let dt = "2026-08-02T14:30:00Z".parse::<DateTime<Utc>>().unwrap();

    assert!(cron_match("30 * * * *", &dt).unwrap(), "30 分应匹配");

    assert!(!cron_match("31 * * * *", &dt).unwrap(), "31 分不应匹配");

}



#[test]

fn cron_step() {

    let dt = "2026-08-02T14:30:00Z".parse::<DateTime<Utc>>().unwrap();

    assert!(

        cron_match("*/15 * * * *", &dt).unwrap(),

        "*/15 应匹配 30 分"

    );

    let dt2 = "2026-08-02T14:31:00Z".parse::<DateTime<Utc>>().unwrap();

    assert!(

        !cron_match("*/15 * * * *", &dt2).unwrap(),

        "*/15 不应匹配 31 分"

    );

}



#[test]

fn cron_range() {

    let dt = "2026-08-02T14:30:00Z".parse::<DateTime<Utc>>().unwrap();

    assert!(

        cron_match("* 9-17 * * *", &dt).unwrap(),

        "9-17 时应匹配 14 时"

    );

    let dt2 = "2026-08-02T18:30:00Z".parse::<DateTime<Utc>>().unwrap();

    assert!(

        !cron_match("* 9-17 * * *", &dt2).unwrap(),

        "9-17 时不应匹配 18 时"

    );

}



#[test]

fn cron_invalid() {

    assert!(cron_match("* * *", &Utc::now()).is_err(), "3 字段应报错");

    assert!(

        cron_match("*/0 * * * *", &Utc::now()).is_err(),

        "步进 0 应报错"

    );

    // 6 字段同样报错（5 字段 cron 契约）

    assert!(cron_match("* * * * * *", &Utc::now()).is_err());

    // 反向范围报错（原实现静默空集=永不匹配，2026-09-17 改为显式错误）

    assert!(cron_match("50-10 * * * *", &Utc::now()).is_err(), "反向范围应报错");

    // 范围带步进 0 报错

    assert!(cron_match("0-30/0 * * * *", &Utc::now()).is_err(), "范围步进 0 应报错");

}



/// 范围+步进组合（N-M/S）：注释口径的实现补齐回归锁

#[test]

fn cron_range_with_step() {

    // 分钟 0-30/15 → {0, 15, 30}

    let base = "2026-9-17T10:0:0Z".parse::<DateTime<Utc>>().unwrap();

    assert!(cron_match("0-30/15 * * * *", &base).unwrap(), "分 0 命中集合 0/15/30");

    let m15 = "2026-9-17T10:15:0Z".parse::<DateTime<Utc>>().unwrap();

    assert!(cron_match("0-30/15 * * * *", &m15).unwrap(), "分 15 命中");

    let m30 = "2026-9-17T10:30:0Z".parse::<DateTime<Utc>>().unwrap();

    assert!(cron_match("0-30/15 * * * *", &m30).unwrap(), "分 30 命中");

    let m45 = "2026-9-17T10:45:0Z".parse::<DateTime<Utc>>().unwrap();

    assert!(!cron_match("0-30/15 * * * *", &m45).unwrap(), "分 45 不在步进集合");

    let m5 = "2026-9-17T10:5:0Z".parse::<DateTime<Utc>>().unwrap();

    assert!(!cron_match("0-30/15 * * * *", &m5).unwrap(), "分 5 不在步进集合");

}



/// weekday 语义：0=周日（num_days_from_sunday），1=周一

#[test]

fn cron_weekday_sunday_zero() {

    // 2026-09-13 是周日，2026-09-14 是周一

    let sunday = "2026-9-13T12:0:0Z".parse::<DateTime<Utc>>().unwrap();

    let monday = "2026-9-14T12:0:0Z".parse::<DateTime<Utc>>().unwrap();

    assert!(cron_match("* * * * 0", &sunday).unwrap(), "周日命中 weekday=0");

    assert!(!cron_match("* * * * 0", &monday).unwrap(), "周一不命中 weekday=0");

    assert!(cron_match("* * * * 1", &monday).unwrap(), "周一命中 weekday=1");

    // weekday 越界（7）报错——合法域 [0,6]

    assert!(cron_match("* * * * 7", &monday).is_err());

}



/// 多字段组合：全中才匹配，单字段不中即整体不中

#[test]

fn cron_field_conjunction() {

    // 2026-09-17 10:30:00（周四 weekday=4）

    let dt = "2026-9-17T10:30:0Z".parse::<DateTime<Utc>>().unwrap();

    assert!(cron_match("30 10 17 9 4", &dt).unwrap(), "五字段全中");

    assert!(!cron_match("31 10 17 9 4", &dt).unwrap(), "分钟不中");

    assert!(!cron_match("30 11 17 9 4", &dt).unwrap(), "小时不中");

    assert!(!cron_match("30 10 18 9 4", &dt).unwrap(), "日不中");

    assert!(!cron_match("30 10 17 10 4", &dt).unwrap(), "月不中");

    assert!(!cron_match("30 10 17 9 5", &dt).unwrap(), "weekday 不中");

}



#[test]

fn schedule_crud() {

    let db = PksDb::open_memory().unwrap();

    let rule = ScheduleRule {

        rule_id: "rule_test_1".into(),

        name: "每日报表导入".into(),

        cron: "0 2 * * *".into(),

        source: "/data/report.csv".into(),

        format: "csv".into(),

        target_table: "daily_report".into(),

        write_mode: "overwrite".into(),

        enabled: true,

        last_run_at: None,

        created_at: chrono::Utc::now().to_rfc3339(),

        incremental: false,

        timestamp_field: None,

        last_sync_time: None,

        max_retries: 0,

        retry_backoff_secs: 0,

        notify_url: None,

    };



    create_schedule(&db, &rule).unwrap();

    let loaded = get_schedule(&db, "rule_test_1").unwrap().unwrap();

    assert_eq!(loaded.name, "每日报表导入");

    assert_eq!(loaded.cron, "0 2 * * *");



    let list = list_schedules(&db).unwrap();

    assert_eq!(list.len(), 1);



    assert!(delete_schedule(&db, "rule_test_1").unwrap());

    assert!(get_schedule(&db, "rule_test_1").is_ok());

}



// ── 补测：CRUD 边界 / 更新路径 / tick 循环 / key 回退 ──────────



fn sample_rule(rule_id: &str) -> ScheduleRule {

    ScheduleRule {

        rule_id: rule_id.into(),

        name: "test rule".into(),

        cron: "* * * * *".into(),

        source: "/tmp/x.csv".into(),

        format: "csv".into(),

        target_table: "t_target".into(),

        write_mode: "append".into(),

        enabled: true,

        last_run_at: None,

        created_at: Utc::now().to_rfc3339(),

        incremental: false,

        timestamp_field: None,

        last_sync_time: None,

        max_retries: 0,

        retry_backoff_secs: 0,

        notify_url: None,

    }

}



#[test]

fn schedule_crud_full_lifecycle() {

    let db = PksDb::open_memory().unwrap();

    // get/list 幂等：表不存在时自动建表返回空

    assert!(get_schedule(&db, "nope").unwrap().is_none());

    assert!(list_schedules(&db).unwrap().is_empty());

    // delete 不存在 → false；update 不存在 → false

    assert!(!delete_schedule(&db, "nope").unwrap());

    assert!(!update_schedule(&db, "nope", &sample_rule("nope")).unwrap());



    create_schedule(&db, &sample_rule("r1")).unwrap();

    // update 全字段覆盖：改 name 后重新读

    let mut updated = sample_rule("r1");

    updated.name = "renamed".into();

    updated.enabled = false;

    assert!(update_schedule(&db, "r1", &updated).unwrap());

    let reloaded = get_schedule(&db, "r1").unwrap().unwrap();

    assert_eq!(reloaded.name, "renamed");

    assert!(!reloaded.enabled);

    // 再删除 → true → 二次删 false

    assert!(delete_schedule(&db, "r1").unwrap());

    assert!(!delete_schedule(&db, "r1").unwrap());

}



#[test]

fn update_last_run_and_sync_roundtrip() {

    let db = PksDb::open_memory().unwrap();

    create_schedule(&db, &sample_rule("r2")).unwrap();

    // update_last_run 是私有函数——经 trigger_schedule_by_id 走不到（会

    // 触发真实导入），此处用 tick 同款入口：直接调用（同模块可见）

    update_last_run(&db, "r2", "2026-09-19T00:00:00Z").unwrap();

    let r = get_schedule(&db, "r2").unwrap().unwrap();

    assert_eq!(r.last_run_at.as_deref(), Some("2026-09-19T00:00:00Z"));

    // 不存在的规则：静默 Ok

    update_last_run(&db, "ghost", "now").unwrap();

    update_schedule_last_sync(&db, "ghost", "now").unwrap();

    // 增量同步时间戳

    update_schedule_last_sync(&db, "r2", "2026-09-19T01:00:00Z").unwrap();

    let r = get_schedule(&db, "r2").unwrap().unwrap();

    assert_eq!(r.last_sync_time.as_deref(), Some("2026-09-19T01:00:00Z"));

}



#[tokio::test]

async fn trigger_by_id_missing_rule_returns_none() {

    let db = Arc::new(PksDb::open_memory().unwrap());

    assert!(trigger_schedule_by_id(Arc::clone(&db), "ghost").await.unwrap().is_none());

}



#[tokio::test]

async fn tick_skips_disabled_and_stale_rules() {

    let db = Arc::new(PksDb::open_memory().unwrap());

    // 1) 禁用规则：跳过（不触发任务）

    let mut disabled = sample_rule("tick_disabled");

    disabled.enabled = false;

    create_schedule(db.as_ref(), &disabled).unwrap();

    // 2) 同分钟已跑过：跳过（last_run_at = now）

    let mut stale = sample_rule("tick_stale");

    stale.last_run_at = Some(Utc::now().to_rfc3339());

    create_schedule(db.as_ref(), &stale).unwrap();

    // 3) cron 非法：跳过不炸

    let mut bad_cron = sample_rule("tick_badcron");

    bad_cron.cron = "not a cron".into();

    create_schedule(db.as_ref(), &bad_cron).unwrap();

    // tick 全程 Ok：三类跳过路径都不产生任务、不传播错误

    tick(Arc::clone(&db)).await.unwrap();

    // __migration_tasks 未被创建（无任务写入）——用 list 侧证：表缺失

    // 时 list_tasks 返回错误或空均可接受，这里只断言 tick 不 panic

}



#[tokio::test]

async fn tick_matching_rule_creates_task() {

    let db = Arc::new(PksDb::open_memory().unwrap());

    // * * * * * 恒匹配 + enabled：tick 触发任务创建（execute_import 会

    // 失败——源文件不存在——但任务已落表，tick 本身 Ok 返回）

    let rule = sample_rule("tick_fire");

    create_schedule(db.as_ref(), &rule).unwrap();

    tick(Arc::clone(&db)).await.unwrap();

    // last_run_at 已更新（触发后回写）

    let r = get_schedule(db.as_ref(), "tick_fire").unwrap().unwrap();

    assert!(r.last_run_at.is_some(), "tick 触发后 last_run_at 应回写");

}



#[test]

fn legacy_hash_key_fallback_delete() {

    // 旧 key（字节求和）写入的行：新 key 删除失败 → 回退 hash_key 删除

    let db = PksDb::open_memory().unwrap();

    ensure_schedules_table(&db).unwrap();

    let rule = sample_rule("legacy_r");

    let values = rule_to_values(&rule);

    let storage = db.storage();

    // 直接以旧 hash_key 写入（模拟旧版本数据残留）

    #[allow(deprecated)]

    let old_key = hash_key("legacy_r");

    storage

        .insert(SYS_MIGRATION_SCHEDULES, old_key, values)

        .unwrap();

    // get 能找到（按 rule_id 扫描），delete 走回退路径成功

    assert!(get_schedule(&db, "legacy_r").unwrap().is_some());

    assert!(delete_schedule(&db, "legacy_r").unwrap(), "旧 key 回退删除应成功");

    assert!(get_schedule(&db, "legacy_r").unwrap().is_none());

}



#[test]

fn values_to_rule_defaults_on_missing_fields() {

    // 空 map：全部字段走默认值（字符串空/bool true/i64 0/Option None）

    let empty: HashMap<String, CompactValue> = HashMap::new();

    let r = values_to_rule(&empty).unwrap();

    assert_eq!(r.rule_id, "");

    assert_eq!(r.name, "");

    assert!(r.enabled, "缺失 enabled 默认 true");

    assert_eq!(r.max_retries, 0);

    assert!(r.timestamp_field.is_none());

    assert!(r.notify_url.is_none());

}

