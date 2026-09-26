use super::*;



#[test]

fn task_status_str_roundtrip_all_six() {

    for s in ["pending", "running", "paused", "completed", "failed", "cancelled"] {

        assert_eq!(TaskStatus::from_str(s).as_str(), s, "{s} 往返闭合");

    }

}



#[test]

fn task_status_unknown_falls_back_pending() {

    assert_eq!(TaskStatus::from_str("bogus"), TaskStatus::Pending);

    assert_eq!(TaskStatus::from_str(""), TaskStatus::Pending);

}



#[test]

fn task_status_terminal_matrix() {

    assert!(!TaskStatus::Pending.is_terminal());

    assert!(!TaskStatus::Running.is_terminal());

    assert!(!TaskStatus::Paused.is_terminal());

    assert!(TaskStatus::Completed.is_terminal());

    assert!(TaskStatus::Failed.is_terminal());

    assert!(TaskStatus::Cancelled.is_terminal());

}



#[test]

fn version_status_roundtrip_and_terminal() {

    assert_eq!(VersionStatus::from_str("active"), VersionStatus::Active);

    assert_eq!(VersionStatus::from_str("rolled_back"), VersionStatus::RolledBack);

    assert_eq!(VersionStatus::from_str("whatever"), VersionStatus::Active, "未知回退 Active");

    assert!(VersionStatus::RolledBack.is_rolled_back());

    assert!(!VersionStatus::Active.is_rolled_back());

    assert_eq!(VersionStatus::Active.as_str(), "active");

    assert_eq!(VersionStatus::RolledBack.as_str(), "rolled_back");

}



#[test]

fn version_status_serde_snake_case() {

    let j = serde_json::to_string(&VersionStatus::RolledBack).unwrap();

    assert_eq!(j, r#""rolled_back""#);

    let v: VersionStatus = serde_json::from_str(r#""active""#).unwrap();

    assert_eq!(v, VersionStatus::Active);

}



#[test]

fn perf_config_from_body_clamps_and_whitelist() {

    // 钳制矩阵：越界值收到安全范围

    let body = serde_json::json!({

        "batch_size": 0,           // clamp(1, 1_000_000) → 1

        "parallelism": 999,        // clamp(1, 64) → 64

        "buffer_mb": 0,            // → 1

        "memory_limit_mb": -5,     // → 1

        "index_strategy": "evil; DROP", // 白名单外 → 默认

        "enable_compression": false,

        "enable_vectorized_write": false,

        "enable_encryption": true,

        "enable_checksum": true,

    });

    let cfg = TaskPerfConfig::from_body(&body);

    assert_eq!(cfg.batch_size, 1);

    assert_eq!(cfg.parallelism, 64);

    assert_eq!(cfg.buffer_mb, 1);

    assert_eq!(cfg.memory_limit_mb, 1);

    assert_eq!(cfg.index_strategy, default_index_strategy(), "注入串回退白名单默认");

    assert!(!cfg.enable_compression);

    assert!(!cfg.enable_vectorized_write);

    assert!(cfg.enable_encryption);

    assert!(cfg.enable_checksum);

}



#[test]

fn perf_config_from_body_valid_pass_through() {

    let body = serde_json::json!({

        "batch_size": 5000,

        "parallelism": 8,

        "index_strategy": "rebuild",

    });

    let cfg = TaskPerfConfig::from_body(&body);

    assert_eq!(cfg.batch_size, 5000);

    assert_eq!(cfg.parallelism, 8);

    assert_eq!(cfg.index_strategy, "rebuild");

}



#[test]

fn perf_config_from_body_non_object_defaults() {

    // 无 PartialEq/Serialize：对照 from_body(空对象) 的逐字段一致性

    let cfg = TaskPerfConfig::from_body(&serde_json::json!(42));

    let baseline = TaskPerfConfig::from_body(&serde_json::json!({}));

    assert_eq!(cfg.batch_size, baseline.batch_size);

    assert_eq!(cfg.parallelism, baseline.parallelism);

    assert_eq!(cfg.buffer_mb, baseline.buffer_mb);

    assert_eq!(cfg.memory_limit_mb, baseline.memory_limit_mb);

    assert_eq!(cfg.index_strategy, baseline.index_strategy);

    assert_eq!(cfg.enable_compression, baseline.enable_compression);

    assert_eq!(cfg.enable_encryption, baseline.enable_encryption);

    let cfg = TaskPerfConfig::from_body(&serde_json::json!({}));

    assert_eq!(cfg.batch_size, baseline.batch_size, "空对象 = 非对象 = 全默认");

}



#[test]

fn perf_config_whitelist_three_strategies() {

    for ok in ["rebuild", "realtime", "none"] {

        let cfg = TaskPerfConfig::from_body(&serde_json::json!({"index_strategy": ok}));

        assert_eq!(cfg.index_strategy, ok, "{ok} 白名单内直通");

    }

}



#[test]

fn migration_task_perf_defaults_shape() {

    let t = MigrationTask::perf_defaults("tid", "src", "tgt");

    assert_eq!(t.task_id, "tid");

    assert_eq!(t.name, "tid");

    assert_eq!(t.source, "src");

    assert_eq!(t.target, "tgt");

    assert_eq!(t.status, TaskStatus::Pending);

    assert_eq!(t.write_mode, default_write_mode());

    assert!(t.enable_compression, "默认开压缩");

    assert!(!t.enable_encryption, "默认不加密");

    assert_eq!(t.rows_processed, 0);

}



#[test]

fn migration_entity_def_contract() {

    let e = migration_tasks_entity_def();

    assert!(!e.fields.is_empty(), "系统表有字段");

    assert!(e.fields.iter().any(|f| f.name == "task_id"), "task_id 字段存在");

    assert!(e.fields.iter().any(|f| f.name == "status"), "status 字段存在");

}

