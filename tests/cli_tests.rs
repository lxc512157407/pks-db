//! Plan 10 C5：最小 CLI 集成测试
//!
//! 覆盖目标（对应 docs/test-scenarios/plan10.md）：
//! - TS-CLI-01：init <path> 创建可被 PksDb::open_path 打开的目录
//! - TS-CLI-02：边界值（已存在目录）
//! - TS-CLI-03：异常路径（缺少参数）
//! - TS-CLI-04：exec 读取 DSQP JSON 并输出响应
//! - TS-CLI-05：异常路径（文件不存在、JSON 非法）
//! - TS-CLI-07：stats 输出 cache/metrics
//!
//! 直接调用 lib 中的 `pks_db::cli::run()`，避免子进程沙箱限制。
//! stdout 输出格式由 println! 保证，测试聚焦于返回值和错误分类。

use pks_db::PksDb;
use pks_db::cli::{CliError, run};

/// 构造 args（模拟命令行参数，args[0] 为程序名）
fn args(program: &str, rest: &[&str]) -> Vec<String> {
    let mut v = vec![program.to_string()];
    v.extend(rest.iter().map(|s| s.to_string()));
    v
}

// ─── TS-CLI-01：init 正常路径 ───

/// init 创建目录并可被 PksDb::open_path 再次打开
#[test]
fn init_creates_openable_db() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("newdb");

    let result = run(&args("pks-cli", &["init", db_path.to_str().unwrap()]));
    assert!(result.is_ok(), "init 应成功，实际: {:?}", result.err());

    // 验证路径确实存在且可被重新打开
    assert!(db_path.exists(), "init 后数据库目录应存在");
    let reopened = PksDb::open_path(&db_path);
    assert!(
        reopened.is_ok(),
        "init 创建的数据库应可被 PksDb::open_path 重新打开"
    );
}

// ─── TS-CLI-02：边界值（已存在目录） ───

/// init 对已存在的目录不报错（幂等）
#[test]
fn init_on_existing_dir_is_idempotent() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("existing");

    // 第一次 init
    let r1 = run(&args("pks-cli", &["init", db_path.to_str().unwrap()]));
    assert!(r1.is_ok(), "首次 init 应成功，实际: {:?}", r1.err());

    // 第二次 init 同一路径（幂等，不报错）
    let r2 = run(&args("pks-cli", &["init", db_path.to_str().unwrap()]));
    assert!(r2.is_ok(), "重复 init 应幂等成功，实际: {:?}", r2.err());
}

// ─── TS-CLI-03：异常路径（缺少参数） ───

/// init 无参数应返回 Usage 错误
#[test]
fn init_without_path_returns_usage_error() {
    let result = run(&args("pks-cli", &["init"]));
    assert!(result.is_err(), "init 无参数必须返回错误");
    match result.unwrap_err() {
        CliError::Usage(msg) => assert!(msg.contains("path"), "Usage 错误应提及 path"),
        other => panic!("期望 Usage 错误，实际: {:?}", other),
    }
}

// ─── TS-CLI-04：exec 正常路径 ───

/// exec 读取 insert JSON 并执行成功
#[test]
fn exec_runs_dsqp_json() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("execdb");

    // 先 init
    run(&args("pks-cli", &["init", db_path.to_str().unwrap()])).expect("init 失败");

    // 用 lib API 建表并持久化（cmd_exec 会重新 open_path，entity_graph 从磁盘恢复）
    use pks_db::entity::{EntityDef, FieldDef, FieldType};
    let db = PksDb::open_path(&db_path).expect("打开数据库失败");
    db.create_table(EntityDef {
        table_name: "users".into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "name".into(),
            field_type: FieldType::String,
            ..Default::default()
        }],
        ..Default::default()
    })
    .expect("建表失败");
    drop(db); // 关闭数据库，让磁盘写入完成

    // 写一个 DSQP JSON（Insert 请求）
    let json_path = tmp.path().join("req.json");
    std::fs::write(
        &json_path,
        r#"{
        "operation": "insert",
        "table": "users",
        "data": {"name": "Alice"}
    }"#,
    )
    .expect("写入 JSON 失败");

    let result = run(&args(
        "pks-cli",
        &[
            "exec",
            db_path.to_str().unwrap(),
            json_path.to_str().unwrap(),
        ],
    ));
    assert!(result.is_ok(), "exec 应成功，实际: {:?}", result.err());
}

// ─── TS-CLI-05：异常路径 ───

/// exec 指定不存在的 JSON 文件应返回 Exec 错误
#[test]
fn exec_missing_json_file_fails() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("missingdb");
    run(&args("pks-cli", &["init", db_path.to_str().unwrap()])).expect("init 失败");

    let result = run(&args(
        "pks-cli",
        &["exec", db_path.to_str().unwrap(), "/nonexistent/file.json"],
    ));
    assert!(result.is_err(), "exec 不存在的文件必须失败");
    match result.unwrap_err() {
        CliError::Exec(msg) => assert!(
            msg.contains("读取") || msg.contains("read"),
            "应提示文件不可读"
        ),
        other => panic!("期望 Exec 错误，实际: {:?}", other),
    }
}

/// exec 非法 JSON 应返回 Exec 错误且不 panic
#[test]
fn exec_invalid_json_fails_gracefully() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("invaliddb");
    run(&args("pks-cli", &["init", db_path.to_str().unwrap()])).expect("init 失败");

    let json_path = tmp.path().join("bad.json");
    std::fs::write(&json_path, "this is not json {{{").expect("写入失败");

    let result = run(&args(
        "pks-cli",
        &[
            "exec",
            db_path.to_str().unwrap(),
            json_path.to_str().unwrap(),
        ],
    ));
    assert!(result.is_err(), "非法 JSON 必须失败");
    match result.unwrap_err() {
        CliError::Exec(msg) => {
            assert!(
                msg.contains("解析失败") || msg.contains("parse") || msg.contains("JSON"),
                "应提示解析错误，实际: {}",
                msg
            );
        }
        other => panic!("期望 Exec 错误，实际: {:?}", other),
    }
}

// ─── TS-CLI-07：stats 输出 ───

/// stats 对已初始化的数据库应成功返回（metrics 集成验证）
#[test]
fn stats_succeeds_on_initialized_db() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("statsdb");

    run(&args("pks-cli", &["init", db_path.to_str().unwrap()])).expect("init 失败");

    // stats 内部调用 DsqpOperation::Metrics 获取计数器
    let result = run(&args("pks-cli", &["stats", db_path.to_str().unwrap()]));
    assert!(result.is_ok(), "stats 应成功，实际: {:?}", result.err());
}

// ─── 子命令校验 ───

/// 未知子命令应返回 Usage 错误
#[test]
fn unknown_subcommand_returns_usage_error() {
    let result = run(&args("pks-cli", &["frobnicate"]));
    assert!(result.is_err(), "未知子命令必须返回错误");
    match result.unwrap_err() {
        CliError::Usage(msg) => assert!(
            msg.contains("未知") || msg.contains("unknown"),
            "应提示未知子命令"
        ),
        other => panic!("期望 Usage 错误，实际: {:?}", other),
    }
}

/// 无子命令应返回 Usage 错误
#[test]
fn no_subcommand_returns_usage_error() {
    let result = run(&args("pks-cli", &[]));
    assert!(result.is_err(), "无子命令必须返回错误");
    match result.unwrap_err() {
        CliError::Usage(_) => {} // 符合预期
        other => panic!("期望 Usage 错误，实际: {:?}", other),
    }
}

/// --help 应成功返回
#[test]
fn help_flag_succeeds() {
    let result = run(&args("pks-cli", &["--help"]));
    assert!(result.is_ok(), "--help 应成功退出");
}
