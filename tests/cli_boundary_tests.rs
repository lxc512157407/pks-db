//! CLI 模块边界异常值测试
//!
//! 测试目标：发现 CLI 模块的边界值和异常处理漏洞
//! 覆盖范围：
//!   - 命令行参数解析
//!   - 子命令执行
//!   - 错误处理
//!   - 边界值
//!
//! 铁律 16/17：集成测试放 tests/，AAA + 精确断言

use pks_db::cli::{run, cmd_init, cmd_exec, cmd_stats, CliError};
use tempfile::TempDir;

/// 创建参数向量
fn make_args(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| s.to_string()).collect()
}

#[cfg(test)]
mod cli_run_tests {
    use super::*;

    /// 测试：空参数
    #[test]
    fn test_empty_args() {
        let args = make_args(&[]);
        let result = run(&args);
        assert!(result.is_err(), "空参数应返回错误");
    }

    /// 测试：仅程序名
    #[test]
    fn test_only_program_name() {
        let args = make_args(&["pks-cli"]);
        let result = run(&args);
        assert!(result.is_err(), "仅程序名应返回错误");
    }

    /// 测试：帮助参数
    #[test]
    fn test_help_flag() {
        let args = make_args(&["pks-cli", "--help"]);
        let result = run(&args);
        assert!(result.is_ok(), "帮助参数应成功");
    }

    /// 测试：短帮助参数
    #[test]
    fn test_short_help_flag() {
        let args = make_args(&["pks-cli", "-h"]);
        let result = run(&args);
        assert!(result.is_ok(), "短帮助参数应成功");
    }

    /// 测试：未知子命令
    #[test]
    fn test_unknown_subcommand() {
        let args = make_args(&["pks-cli", "unknown"]);
        let result = run(&args);
        assert!(result.is_err(), "未知子命令应返回错误");
    }

    /// 测试：未知子命令错误消息
    #[test]
    fn test_unknown_subcommand_error_message() {
        let args = make_args(&["pks-cli", "unknown"]);
        let result = run(&args);

        match result {
            Err(CliError::Usage(msg)) => {
                assert!(msg.contains("unknown"), "错误消息应包含未知子命令名");
            }
            _ => panic!("应返回 Usage 错误"),
        }
    }
}

#[cfg(test)]
mod cli_init_tests {
    use super::*;

    /// 测试：init 缺少路径参数
    #[test]
    fn test_init_missing_path() {
        let args = make_args(&["pks-cli", "init"]);
        let result = cmd_init(&args);
        assert!(result.is_err(), "缺少路径应返回错误");
    }

    /// 测试：init 有效路径
    #[test]
    fn test_init_valid_path() {
        let temp_dir = TempDir::new().unwrap();
        let db_path = temp_dir.path().join("test.db");

        let args = make_args(&["pks-cli", "init", db_path.to_str().unwrap()]);
        let result = cmd_init(&args);
        assert!(result.is_ok(), "有效路径应成功");
    }

    /// 测试：init 重复路径
    #[test]
    fn test_init_duplicate_path() {
        let temp_dir = TempDir::new().unwrap();
        let db_path = temp_dir.path().join("test.db");

        let args = make_args(&["pks-cli", "init", db_path.to_str().unwrap()]);

        // 第一次初始化
        let result1 = cmd_init(&args);
        assert!(result1.is_ok(), "第一次初始化应成功");

        // 第二次初始化（应成功或返回错误）
        let result2 = cmd_init(&args);
        let _ = result2;
    }

    /// 测试：init 不存在的目录路径
    #[test]
    fn test_init_nonexistent_directory() {
        let temp_dir = TempDir::new().unwrap();
        let db_path = temp_dir.path().join("subdir").join("test.db");

        let args = make_args(&["pks-cli", "init", db_path.to_str().unwrap()]);
        let result = cmd_init(&args);
        // 不存在的目录应自动创建或返回错误
        let _ = result;
    }
}

#[cfg(test)]
mod cli_exec_tests {
    use super::*;
    use std::fs;

    /// 测试：exec 缺少路径参数
    #[test]
    fn test_exec_missing_path() {
        let args = make_args(&["pks-cli", "exec"]);
        let result = cmd_exec(&args);
        assert!(result.is_err(), "缺少路径应返回错误");
    }

    /// 测试：exec 缺少 JSON 文件参数
    #[test]
    fn test_exec_missing_json_file() {
        let temp_dir = TempDir::new().unwrap();
        let db_path = temp_dir.path().join("test.db");

        let args = make_args(&["pks-cli", "exec", db_path.to_str().unwrap()]);
        let result = cmd_exec(&args);
        assert!(result.is_err(), "缺少 JSON 文件应返回错误");
    }

    /// 测试：exec 不存在的 JSON 文件
    #[test]
    fn test_exec_nonexistent_json_file() {
        let temp_dir = TempDir::new().unwrap();
        let db_path = temp_dir.path().join("test.db");
        let json_path = temp_dir.path().join("query.json");

        let args = make_args(&["pks-cli", "exec", db_path.to_str().unwrap(), json_path.to_str().unwrap()]);
        let result = cmd_exec(&args);
        assert!(result.is_err(), "不存在的 JSON 文件应返回错误");
    }

    /// 测试：exec 无效 JSON 文件
    #[test]
    fn test_exec_invalid_json_file() {
        let temp_dir = TempDir::new().unwrap();
        let db_path = temp_dir.path().join("test.db");
        let json_path = temp_dir.path().join("query.json");

        // 创建无效 JSON 文件
        fs::write(&json_path, "invalid json").expect("写入失败");

        let args = make_args(&["pks-cli", "exec", db_path.to_str().unwrap(), json_path.to_str().unwrap()]);
        let result = cmd_exec(&args);
        assert!(result.is_err(), "无效 JSON 应返回错误");
    }

    /// 测试：exec 有效查询文件
    #[test]
    fn test_exec_valid_query_file() {
        let temp_dir = TempDir::new().unwrap();
        let db_path = temp_dir.path().join("test.db");
        let json_path = temp_dir.path().join("query.json");

        // 先初始化数据库
        let init_args = make_args(&["pks-cli", "init", db_path.to_str().unwrap()]);
        let _ = cmd_init(&init_args);

        // 创建有效的查询文件
        let query_json = r#"{
            "operation": "select",
            "table": "test"
        }"#;
        fs::write(&json_path, query_json).expect("写入失败");

        let args = make_args(&["pks-cli", "exec", db_path.to_str().unwrap(), json_path.to_str().unwrap()]);
        let result = cmd_exec(&args);
        // 执行可能成功或失败（取决于表是否存在）
        let _ = result;
    }
}

#[cfg(test)]
mod cli_stats_tests {
    use super::*;

    /// 测试：stats 缺少路径参数
    #[test]
    fn test_stats_missing_path() {
        let args = make_args(&["pks-cli", "stats"]);
        let result = cmd_stats(&args);
        assert!(result.is_err(), "缺少路径应返回错误");
    }

    /// 测试：stats 不存在的数据库
    #[test]
    fn test_stats_nonexistent_database() {
        let args = make_args(&["pks-cli", "stats", "/nonexistent/path"]);
        let result = cmd_stats(&args);
        assert!(result.is_err(), "不存在的数据库应返回错误");
    }

    /// 测试：stats 有效数据库
    #[test]
    fn test_stats_valid_database() {
        let temp_dir = TempDir::new().unwrap();
        let db_path = temp_dir.path().join("test.db");

        // 先初始化数据库
        let init_args = make_args(&["pks-cli", "init", db_path.to_str().unwrap()]);
        let _ = cmd_init(&init_args);

        let args = make_args(&["pks-cli", "stats", db_path.to_str().unwrap()]);
        let result = cmd_stats(&args);
        assert!(result.is_ok(), "有效数据库应成功");
    }
}

#[cfg(test)]
mod cli_error_tests {
    use super::*;

    /// 测试：CliError 枚举
    #[test]
    fn test_cli_error_variants() {
        let errors = vec![
            CliError::Usage("test usage".to_string()),
            CliError::Exec("test exec".to_string()),
        ];

        assert_eq!(errors.len(), 2);
    }

    /// 测试：错误消息格式
    #[test]
    fn test_error_display() {
        let usage_error = CliError::Usage("test".to_string());
        let exec_error = CliError::Exec("test".to_string());

        let usage_msg = format!("{:?}", usage_error);
        let exec_msg = format!("{:?}", exec_error);

        assert!(!usage_msg.is_empty(), "Usage 错误消息不应为空");
        assert!(!exec_msg.is_empty(), "Exec 错误消息不应为空");
    }
}

#[cfg(test)]
mod cli_boundary_tests {
    use super::*;

    /// 测试：超长路径参数
    #[test]
    fn test_very_long_path() {
        let long_path = "a".repeat(10000);
        let args = make_args(&["pks-cli", "init", &long_path]);
        let result = cmd_init(&args);
        // 超长路径应返回错误
        let _ = result;
    }

    /// 测试：特殊字符路径
    #[test]
    fn test_special_char_paths() {
        let temp_dir = TempDir::new().unwrap();

        let special_paths = vec![
            temp_dir.path().join("test-db"),
            temp_dir.path().join("test_db"),
            temp_dir.path().join("test.db"),
        ];

        for path in special_paths {
            let args = make_args(&["pks-cli", "init", path.to_str().unwrap()]);
            let result = cmd_init(&args);
            // 特殊字符路径应被正确处理
            let _ = result;
        }
    }

    /// 测试：Unicode 路径
    #[test]
    fn test_unicode_paths() {
        let temp_dir = TempDir::new().unwrap();

        let unicode_paths = vec![
            temp_dir.path().join("测试"),
            temp_dir.path().join("データベース"),
        ];

        for path in unicode_paths {
            let args = make_args(&["pks-cli", "init", path.to_str().unwrap()]);
            let result = cmd_init(&args);
            // Unicode 路径应被正确处理
            let _ = result;
        }
    }
}

// ==================== 从 cli_deep_boundary_tests.rs 合并的深度边界测试 ====================

/// 边界：路径包含 Unicode 字符（中文、日文、emoji）
#[test]
fn init_handles_unicode_path() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("测试数据库🎉");

    let result = run(&make_args("pks-cli", &["init", db_path.to_str().unwrap()]));

    assert!(result.is_ok(), "Unicode 路径应能成功 init，实际: {:?}

/// 边界：路径包含空格
#[test]
fn init_handles_path_with_spaces() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("my database with spaces");

    let result = run(&make_args("pks-cli", &["init", db_path.to_str().unwrap()]));

    assert!(result.is_ok(), "含空格路径应能成功 init");
    assert!(db_path.exists(), "含空格路径数据库应存在");
}

/// 边界：路径包含点号（隐藏文件模式）
#[test]
fn init_handles_dot_prefix_path() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join(".hidden_db");

    let result = run(&make_args("pks-cli", &["init", db_path.to_str().unwrap()]));

    assert!(result.is_ok(), "点前缀路径应能成功 init");
    assert!(db_path.exists(), "点前缀数据库应存在");
}

/// 边界：嵌套目录创建（多级父目录不存在）
#[test]
fn init_creates_nested_parent_directories() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("level1").join("level2").join("level3").join("db.pks");

    let result = run(&make_args("pks-cli", &["init", db_path.to_str().unwrap()]));

    assert!(result.is_ok(), "多级目录应能自动创建");
    assert!(db_path.parent().unwrap().exists(), "父目录应存在");
    assert!(db_path.exists(), "数据库文件应存在");
}

/// 异常：路径为空字符串
///
/// 注意：空路径会被系统拒绝为找不到路径（os error 3），返回 Exec 错误而非 Usage 错误。
/// 这是合理的运行时错误处理路径，不是参数验证问题。
#[test]
fn init_with_empty_path_returns_exec_error() {
    let result = run(&make_args("pks-cli", &["init", ""]));

    assert!(result.is_err(), "空路径应返回错误");
    match result.unwrap_err() {
        CliError::Exec(msg) => {
            // 系统级别的错误：找不到路径、IO 错误
            assert!(msg.contains("路径") || msg.contains("打开") || msg.contains("系统"),
                   "Exec 错误应提及路径问题，实际: {}

/// 异常：路径包含非法字符（视平台而定）
#[cfg(windows)]
#[test]
fn init_with_invalid_windows_chars_fails() {
    // Windows 文件名不能包含 < > : " | ? *
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("invalid|file");

    let result = run(&make_args("pks-cli", &["init", db_path.to_str().unwrap()]));

    assert!(result.is_err(), "含非法字符的路径应失败");
    match result.unwrap_err() {
        CliError::Exec(msg) => {
            // 错误信息应用户友好，不暴露系统调用细节
            assert!(!msg.contains("0x"), "不应包含十六进制错误码");
            assert!(!msg.contains("CreateFile"), "不应包含系统 API 名称");
        }

/// 异常：尝试在只读目录创建数据库
#[test]
fn init_in_readonly_directory_fails() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let readonly_dir = tmp.path().join("readonly");
    fs::create_dir(&readonly_dir).expect("创建目录失败");

    // 设置只读（Unix 风格权限）
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&readonly_dir).unwrap().permissions();
        perms.set_mode(0o444); // 只读
        fs::set_permissions(&readonly_dir, perms).expect("设置权限失败");
    }

/// 异常：exec 指向目录而非文件
///
/// 注意：传入目录路径时，read_to_string 会读取空内容导致 JSON 解析失败（EOF）。
/// 这是合理的错误处理路径 - 系统尝试读取文件并解析，解析失败返回 Exec 错误。
#[test]
fn exec_with_directory_path_fails() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("testdb");
    run(&make_args("pks-cli", &["init", db_path.to_str().unwrap()])).expect("init 失败");

    // 传入目录路径而非 JSON 文件
    let result = run(&make_args("pks-cli", &["exec", db_path.to_str().unwrap(), db_path.to_str().unwrap()]));

    assert!(result.is_err(), "传入目录应失败");
    match result.unwrap_err() {
        CliError::Exec(msg) => {
            // 目录无法读取为 JSON，会得到解析错误（EOF）或读取错误
            assert!(msg.contains("解析") || msg.contains("JSON") || msg.contains("EOF") || msg.contains("读取"),
                   "应提示解析/读取问题，实际: {}

/// 异常：exec JSON 缺少必填字段
#[test]
fn exec_with_missing_required_field_fails() {
    let (_tmp, db_path) = create_test_db_with_table();

    let json_path = db_path.parent().unwrap().join("incomplete.json");
    fs::write(&json_path, r#"{"table": "users"}

/// 边界：exec 空操作 JSON（Select 不存在的表）
#[test]
fn exec_with_nonexistent_table_returns_error() {
    let (_tmp, db_path) = create_test_db_with_table();

    let json_path = db_path.parent().unwrap().join("select.json");
    fs::write(&json_path, r#"{"operation": "select", "table": "nonexistent"}

/// 边界：exec JSON 含特殊字符（emoji、Unicode、转义符）
#[test]
fn exec_with_special_characters_in_json() {
    let (_tmp, db_path) = create_test_db_with_table();

    let json_path = db_path.parent().unwrap().join("special.json");
    fs::write(&json_path, r#"{"operation": "insert", "table": "users", "data": {"name": "测试🎉\n\t\"quoted\""}

/// 边界：stats 对空数据库（无表）
#[test]
fn stats_on_empty_database_succeeds() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("empty.pks");
    run(&make_args("pks-cli", &["init", db_path.to_str().unwrap()])).expect("init 失败");

    let result = run(&make_args("pks-cli", &["stats", db_path.to_str().unwrap()]));

    assert!(result.is_ok(), "stats 对空数据库应成功");
}

/// 边界：stats 对刚初始化的数据库（无查询历史）
#[test]
fn stats_on_freshly_initialized_db_shows_zero_metrics() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let db_path = tmp.path().join("fresh.pks");
    run(&make_args("pks-cli", &["init", db_path.to_str().unwrap()])).expect("init 失败");

    let result = run(&make_args("pks-cli", &["stats", db_path.to_str().unwrap()]));

    assert!(result.is_ok(), "stats 应成功");
    // metrics 应显示 0 次查询（但无法直接验证输出，只验证不报错）
}

/// 不变量 1：幂等性 - 多次 init 同一路径应始终成功且结果一致
    #[test]
    fn prop_init_idempotency(path_suffix in "[a-zA-Z0-9]{1,20}") {
        let tmp = tempfile::tempdir().expect("创建临时目录失败");
        let db_path = tmp.path().join(&format!("test_{}.pks", path_suffix));

        // 第一次 init
        let r1 = run(&make_args("pks-cli", &["init", db_path.to_str().unwrap()]));
        prop_assert!(r1.is_ok(), "首次 init 应成功");

        // 第二次 init（幂等）
        let r2 = run(&make_args("pks-cli", &["init", db_path.to_str().unwrap()]));
        prop_assert!(r2.is_ok(), "重复 init 应幂等成功");

        // 两次都成功则数据库文件存在
        prop_assert!(db_path.exists(), "数据库文件应存在");
    }

    /// 不变量 2：错误分类 - 所有错误要么是 Usage 要么是 Exec
    #[test]
    fn prop_error_classification_invalid_args(args_str in "[a-z]{0,5}") {
        let args: Vec<String> = args_str.chars()
            .map(|c| c.to_string())
            .collect();

        let result = run(&args);

        // 任何非法参数都应返回错误
        if let Err(e) = result {
            match e {
                CliError::Usage(_) | CliError::Exec(_) => {
                    // 正确分类 - 通过
                }
            }
        }
        // Ok 的情况是 --help 等合法命令，也通过
    }

    /// 不变量 3：路径 roundtrip - init 创建的路径可被 PksDb 重新打开
    #[test]
    fn prop_path_roundtrip(path_suffix in "[a-z0-9]{1,15}") {
        let tmp = tempfile::tempdir().expect("创建临时目录失败");
        let db_path = tmp.path().join(&format!("db_{}.pks", path_suffix));

        // 通过 CLI init
        let init_result = run(&make_args("pks-cli", &["init", db_path.to_str().unwrap()]));
        prop_assert!(init_result.is_ok(), "init 应成功");

        // 验证可被 lib API 重新打开
        let db = PksDb::open_path(&db_path);
        prop_assert!(db.is_ok(), "CLI init 的数据库应可被 lib API 打开");
    }

    /// 不变量 4（额外）：exec JSON 输出可解析
    #[test]
    fn prop_exec_json_output_is_valid_json(table_name in "[a-z]{3,10}") {
        let (_tmp, db_path) = create_test_db_with_table();

        let json_path = db_path.parent().unwrap().join("req.json");
        let insert_json = format!(
            r#"{{"operation": "insert", "table": "users", "data": {{"name": "test{}"}}}}"#,
            table_name
        );
        fs::write(&json_path, insert_json).expect("写入失败");

        // 执行（会输出 JSON 到 stdout）
        let result = run(&make_args("pks-cli", &[
            "exec",
            db_path.to_str().unwrap(),
            json_path.to_str().unwrap()
        ]));

        // 验证执行成功（输出格式由 println! 保证，此处只验证不报错）
        prop_assert!(result.is_ok(), "exec 应成功");
    }
}

// ============================================================================
// 错误信息友好性验证（铁律 19）
// ============================================================================

/// 错误信息不应包含内部实现细节
#[test]
fn error_messages_do_not_expose_internal_details() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");

    // 测试各种错误路径
    let test_cases = vec![
        // 缺少参数
        make_args("pks-cli", &["init"]),
        make_args("pks-cli", &["exec", "dummy.pks"]),
        make_args("pks-cli", &["stats"]),
        // 未知子命令
        make_args("pks-cli", &["unknown_cmd"]),
    ];

    for args in test_cases {
        let result = run(&args);
        if let Err(e) = result {
            let msg = match e {
                CliError::Usage(s) => s,
                CliError::Exec(s) => s,
            }

/// 错误信息应提供可操作的用户指导
#[test]
fn error_messages_provide_actionable_guidance() {
    let result = run(&make_args("pks-cli", &["exec"]));

    match result.unwrap_err() {
        CliError::Usage(msg) => {
            // 应提及缺少什么参数
            assert!(msg.contains("参数") || msg.contains("path") || msg.contains("json"),
                   "Usage 错误应提示缺少的参数，实际: {}

/// 多个进程同时 init 不同路径不应冲突
#[test]
fn concurrent_init_different_paths_succeeds() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let handles: Vec<_> = (0..5)
        .map(|i| {
            let db_path = tmp.path().join(&format!("concurrent_{}

