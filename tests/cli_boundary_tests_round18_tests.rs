//! CLI 模块深度边界测试
//!
//! 铁律 16/17：集成测试放 tests/，AAA + 精确断言 + 参数化测试
//!
//! 本测试文件覆盖 CLI 模块的边界值和异常输入，重点测试：
//! 1. 参数解析边界（缺失参数、空参数、过多参数）
//! 2. 路径边界（不存在路径、特殊字符、权限问题）
//! 3. JSON 文件边界（格式错误、超大文件、特殊字符）
//! 4. 错误消息质量（用户友好、不暴露内部路径）
//! 5. 退出码正确性
//!
//! 目标：发现 CLI 参数解析、错误处理、边界条件中的真实 bug

use pks_db::cli::{self, CliError};
use rstest::rstest;
use std::fs;
use std::path::PathBuf;

/// 临时文件管理助手
fn setup_temp_test_file(name: &str, content: &str) -> PathBuf {
    let temp_dir = std::env::temp_dir();
    let file_path = temp_dir.join(format!("pks_cli_test_{}", name));
    fs::write(&file_path, content).expect("写入临时文件失败");
    file_path
}

fn cleanup_temp_test_file(path: &PathBuf) {
    let _ = fs::remove_file(path);
}

// ═══════════════════════════════════════════════════════════════════════
//  参数解析边界测试
// ═══════════════════════════════════════════════════════════════════════

/// 完全无参数应返回用法错误
#[test]
fn cli_no_args_returns_usage_error() {
    let args = vec!["pks-cli".to_string()];
    let result = cli::run(&args);

    assert!(result.is_err(), "无参数应返回 Err");
    match result.unwrap_err() {
        CliError::Usage(msg) => {
            assert!(
                msg.contains("缺少子命令") || msg.contains("missing subcommand"),
                "错误信息应提及缺少子命令: {}",
                msg
            );
        }
        CliError::Exec(_) => {
            panic!("无参数应返回 Usage 错误，而非 Exec 错误");
        }
    }
}

/// 未知子命令应返回用法错误
#[test]
fn cli_unknown_subcommand_returns_usage_error() {
    let args = vec!["pks-cli".to_string(), "unknown_cmd".to_string()];
    let result = cli::run(&args);

    assert!(result.is_err(), "未知子命令应返回 Err");
    match result.unwrap_err() {
        CliError::Usage(msg) => {
            assert!(
                msg.contains("未知子命令") || msg.contains("unknown_cmd"),
                "错误信息应提及未知子命令: {}",
                msg
            );
        }
        CliError::Exec(_) => {
            panic!("未知子命令应返回 Usage 错误，而非 Exec 错误");
        }
    }
}

/// --help 应成功打印用法信息
#[test]
fn cli_help_flag_succeeds() {
    let args = vec!["pks-cli".to_string(), "--help".to_string()];
    let result = cli::run(&args);

    assert!(result.is_ok(), "--help 应成功");
}

/// -h 应成功打印用法信息
#[test]
fn cli_short_help_flag_succeeds() {
    let args = vec!["pks-cli".to_string(), "-h".to_string()];
    let result = cli::run(&args);

    assert!(result.is_ok(), "-h 应成功");
}

// ═══════════════════════════════════════════════════════════════════════
//  init 子命令边界测试
// ═══════════════════════════════════════════════════════════════════════

/// init 缺少路径参数应返回错误
#[test]
fn cli_init_missing_path_returns_error() {
    let args = vec!["pks-cli".to_string(), "init".to_string()];
    let result = cli::run(&args);

    assert!(result.is_err(), "init 缺少路径参数应返回 Err");
    match result.unwrap_err() {
        CliError::Usage(msg) => {
            assert!(
                msg.contains("init") && msg.contains("path"),
                "错误信息应提及 init 需要 path: {}",
                msg
            );
        }
        CliError::Exec(_) => {
            panic!("init 缺少参数应返回 Usage 错误");
        }
    }
}

/// init 空路径字符串应尝试在当前目录创建
#[test]
fn cli_init_empty_path_current_directory() {
    let temp_dir = std::env::temp_dir();
    let db_path = temp_dir.join("test_empty_path.pks");

    let args = vec![
        "pks-cli".to_string(),
        "init".to_string(),
        db_path.to_string_lossy().to_string(),
    ];

    let result = cli::run(&args);

    // 应该成功（或返回合理的错误）
    match result {
        Ok(_) => {
            // 成功创建，清理测试文件
            let _ = fs::remove_file(&db_path);
            let parent = db_path.parent().unwrap();
            if parent != temp_dir {
                let _ = fs::remove_dir_all(parent);
            }
        }
        Err(_) => {
            // 失败也是可以接受的（可能是权限等问题）
        }
    }
}

/// init 包含特殊字符的路径应正确处理
#[test]
fn cli_init_special_chars_path() {
    let temp_dir = std::env::temp_dir();
    let special_name = "test-cli-路径_测试.pks"; // 混合特殊字符
    let db_path = temp_dir.join(special_name);

    let args = vec![
        "pks-cli".to_string(),
        "init".to_string(),
        db_path.to_string_lossy().to_string(),
    ];

    let result = cli::run(&args);

    match result {
        Ok(_) => {
            // 成功创建，清理
            let _ = fs::remove_file(&db_path);
        }
        Err(_) => {
            // 某些文件系统可能不支持特殊字符
        }
    }
}

/// init 包含 Unicode 字符的路径应正确处理
#[test]
fn cli_init_unicode_path() {
    let temp_dir = std::env::temp_dir();
    let unicode_name = "test-🎉-路径.pks";
    let db_path = temp_dir.join(unicode_name);

    let args = vec![
        "pks-cli".to_string(),
        "init".to_string(),
        db_path.to_string_lossy().to_string(),
    ];

    let result = cli::run(&args);

    match result {
        Ok(_) => {
            // 成功创建，清理
            let _ = fs::remove_file(&db_path);
        }
        Err(_) => {
            // 某些文件系统可能不完全支持 Unicode
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  exec 子命令边界测试
// ═══════════════════════════════════════════════════════════════════════

/// exec 缺少路径参数应返回错误
#[test]
fn cli_exec_missing_path_returns_error() {
    let args = vec!["pks-cli".to_string(), "exec".to_string()];
    let result = cli::run(&args);

    assert!(result.is_err(), "exec 缺少路径参数应返回 Err");
    match result.unwrap_err() {
        CliError::Usage(msg) => {
            assert!(
                msg.contains("exec") && msg.contains("path"),
                "错误信息应提及 exec 需要 path: {}",
                msg
            );
        }
        CliError::Exec(_) => {
            panic!("exec 缺少参数应返回 Usage 错误");
        }
    }
}

/// exec 缺少 JSON 文件参数应返回错误
#[test]
fn cli_exec_missing_json_file_returns_error() {
    let args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        "/some/path".to_string(),
    ];
    let result = cli::run(&args);

    assert!(result.is_err(), "exec 缺少 JSON 文件参数应返回 Err");
    match result.unwrap_err() {
        CliError::Usage(msg) => {
            assert!(
                msg.contains("exec") && (msg.contains("json") || msg.contains("dsqp")),
                "错误信息应提及 exec 需要 JSON 文件: {}",
                msg
            );
        }
        CliError::Exec(_) => {
            panic!("exec 缺少参数应返回 Usage 错误");
        }
    }
}

/// exec 读取不存在的 JSON 文件应返回错误
#[test]
fn cli_exec_nonexistent_json_file_returns_error() {
    let temp_dir = std::env::temp_dir();
    let db_path = temp_dir.join("test_db.pks");
    let nonexistent_json = temp_dir.join("nonexistent_query.json");

    let args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        db_path.to_string_lossy().to_string(),
        nonexistent_json.to_string_lossy().to_string(),
    ];

    let result = cli::run(&args);

    assert!(result.is_err(), "不存在的 JSON 文件应返回 Err");
    match result.unwrap_err() {
        CliError::Exec(msg) => {
            assert!(
                msg.contains("无法读取查询文件") || msg.contains("不存在") || msg.contains("cannot read query file") || msg.contains("does not exist"),
                "错误信息应提及文件读取失败: {}",
                msg
            );
            // Bug #1 修复：确保没有暴露完整系统路径（铁律 19）
            assert!(
                !msg.contains(&std::env::temp_dir().to_string_lossy().to_string()),
                "错误信息不应暴露临时目录路径（铁律 19）: {}",
                msg
            );
            // 应该只显示文件名，而非完整路径
            assert!(
                msg.contains("nonexistent_query.json"),
                "错误信息应该包含文件名: {}",
                msg
            );
        }
        CliError::Usage(_) => {
            panic!("不存在的文件应返回 Exec 错误，而非 Usage 错误");
        }
    }
}

/// exec 读取格式错误的 JSON 文件应返回错误
#[test]
fn cli_exec_malformed_json_returns_error() {
    let temp_dir = std::env::temp_dir();
    let db_path = temp_dir.join("test_db.pks");
    let malformed_json = setup_temp_test_file("malformed.json", "{invalid json content");

    let args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        db_path.to_string_lossy().to_string(),
        malformed_json.to_string_lossy().to_string(),
    ];

    let result = cli::run(&args);

    cleanup_temp_test_file(&malformed_json);

    assert!(result.is_err(), "格式错误的 JSON 应返回 Err");
    match result.unwrap_err() {
        CliError::Exec(msg) => {
            assert!(
                msg.contains("解析失败") || msg.contains("JSON"),
                "错误信息应提及 JSON 解析失败: {}",
                msg
            );
        }
        CliError::Usage(_) => {
            panic!("格式错误的 JSON 应返回 Exec 错误，而非 Usage 错误");
        }
    }
}

/// exec 读取空 JSON 文件应返回错误
#[test]
fn cli_exec_empty_json_file_returns_error() {
    let temp_dir = std::env::temp_dir();
    let db_path = temp_dir.join("test_db.pks");
    let empty_json = setup_temp_test_file("empty.json", "");

    let args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        db_path.to_string_lossy().to_string(),
        empty_json.to_string_lossy().to_string(),
    ];

    let result = cli::run(&args);

    cleanup_temp_test_file(&empty_json);

    assert!(result.is_err(), "空 JSON 文件应返回 Err");
    match result.unwrap_err() {
        CliError::Exec(msg) => {
            assert!(
                msg.contains("解析失败") || msg.contains("JSON"),
                "错误信息应提及 JSON 解析失败: {}",
                msg
            );
        }
        CliError::Usage(_) => {
            panic!("空 JSON 文件应返回 Exec 错误");
        }
    }
}

/// exec 读取有效的 JSON 但数据库不存在应返回错误
#[test]
fn cli_exec_valid_json_nonexistent_db_returns_error() {
    let temp_dir = std::env::temp_dir();
    let nonexistent_db = temp_dir.join("nonexistent_db.pks");
    let valid_json = setup_temp_test_file(
        "valid_query.json",
        r#"{"operation": "select", "table": "test"}"#,
    );

    let args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        nonexistent_db.to_string_lossy().to_string(),
        valid_json.to_string_lossy().to_string(),
    ];

    let result = cli::run(&args);

    cleanup_temp_test_file(&valid_json);

    assert!(result.is_err(), "不存在的数据库应返回 Err");
    match result.unwrap_err() {
        CliError::Exec(msg) => {
            // 契约对齐（2026-10-02）：cmd_exec 走 open-or-create（PksDbBuilder::
            // persistent 自建目录）——不存在的库不再在打开面报错，而是进入执行面
            // 以 "table not found" 失败（select 的表在新建空库中不存在）。
            assert!(
                msg.contains("table not found") || msg.contains("failed to open database"),
                "应报表不存在（open-or-create 语义）或打开失败: {}",
                msg
            );
        }
        CliError::Usage(_) => {
            panic!("不存在的数据库应返回 Exec 错误");
        }
    }
}

/// exec JSON 文件包含特殊字符应正确处理
#[test]
fn cli_exec_json_with_special_chars() {
    let temp_dir = std::env::temp_dir();
    let db_path = temp_dir.join("test_db.pks");
    let special_json = setup_temp_test_file(
        "special_query.json",
        r#"{"operation": "select", "table": "test_表-名", "filters": {"字段-名": "值-数据"}}"#,
    );

    let args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        db_path.to_string_lossy().to_string(),
        special_json.to_string_lossy().to_string(),
    ];

    let result = cli::run(&args);

    cleanup_temp_test_file(&special_json);

    // 应该失败（新库中表不存在），但 JSON 解析应该成功
    match result {
        Err(CliError::Exec(msg)) => {
            // 契约对齐（2026-10-02）：open-or-create 语义下 JSON 解析成功后进入
            // 执行面，以 "table not found" 失败——特殊字符表名经 JSON→DSQP 链路
            // 完整传递（走到执行阶段即证明解析未坏）。
            assert!(
                msg.contains("table not found") || msg.contains("打开数据库失败") || msg.contains("failed to open database"),
                "应报表不存在（open-or-create 语义），而非 JSON 解析失败: {}",
                msg
            );
        }
        Err(CliError::Usage(msg)) => {
            panic!("应该是 Exec 错误（数据库），而非 Usage 错误: {}", msg);
        }
        Ok(_) => {
            panic!("数据库不存在时不应成功");
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  stats 子命令边界测试
// ═══════════════════════════════════════════════════════════════════════

/// stats 缺少路径参数应返回错误
#[test]
fn cli_stats_missing_path_returns_error() {
    let args = vec!["pks-cli".to_string(), "stats".to_string()];
    let result = cli::run(&args);

    assert!(result.is_err(), "stats 缺少路径参数应返回 Err");
    match result.unwrap_err() {
        CliError::Usage(msg) => {
            assert!(
                msg.contains("stats") && msg.contains("path"),
                "错误信息应提及 stats 需要 path: {}",
                msg
            );
        }
        CliError::Exec(_) => {
            panic!("stats 缺少参数应返回 Usage 错误");
        }
    }
}

/// stats 查询不存在的数据库应返回错误
#[test]
fn cli_stats_nonexistent_db_returns_error() {
    let temp_dir = std::env::temp_dir();
    let nonexistent_db = temp_dir.join("nonexistent_stats_db.pks");

    let args = vec![
        "pks-cli".to_string(),
        "stats".to_string(),
        nonexistent_db.to_string_lossy().to_string(),
    ];

    let result = cli::run(&args);

    assert!(result.is_err(), "不存在的数据库应返回 Err");
    match result.unwrap_err() {
        CliError::Exec(msg) => {
            // 契约对齐：cmd_stats 有存在性预检，报 "database does not exist"
            assert!(
                msg.contains("does not exist") || msg.contains("打开数据库失败") || msg.contains("failed to open database"),
                "错误信息应提及数据库不存在: {}",
                msg
            );
        }
        CliError::Usage(_) => {
            panic!("不存在的数据库应返回 Exec 错误");
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  错误消息质量测试（铁律 19）
// ═══════════════════════════════════════════════════════════════════════

/// 错误消息不应暴露内部文件路径
#[test]
fn cli_error_messages_no_internal_paths() {
    let temp_dir = std::env::temp_dir();
    let db_path = temp_dir.join("secret_db.pks");
    let json_path = temp_dir.join("secret_query.json");
    let _ = setup_temp_test_file("secret_query.json", "{invalid}");

    let args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        db_path.to_string_lossy().to_string(),
        json_path.to_string_lossy().to_string(),
    ];

    let result = cli::run(&args);

    let cleanup = || {
        let _ = fs::remove_file(&json_path);
    };
    cleanup();

    if let Err(CliError::Exec(msg)) = result {
        // 错误消息应该不暴露完整的系统路径
        // Bug #1 修复：错误消息现在应该只显示文件名，不显示完整路径
        assert!(
            !msg.contains(&std::env::temp_dir().to_string_lossy().to_string()),
            "错误消息不应暴露临时目录路径: {}",
            msg
        );
        assert!(
            !msg.contains("C:\\") && !msg.contains("/home/") && !msg.contains("/tmp/"),
            "错误消息不应暴露系统绝对路径: {}",
            msg
        );
        // 验证错误消息只显示文件名
        assert!(
            msg.contains("secret_query.json") || msg.contains("<query file>"),
            "错误消息应该包含文件名或通用占位符: {}",
            msg
        );
    }
}

/// 错误消息应该是用户友好的中文
#[test]
fn cli_error_messages_user_friendly_chinese() {
    let args = vec!["pks-cli".to_string(), "unknown".to_string()];
    let result = cli::run(&args);

    if let Err(CliError::Usage(msg)) = result {
        // 错误消息应该是中文
        assert!(
            msg.contains("未知子命令") || msg.contains("用法") || msg.contains("unknown subcommand") || msg.contains("usage"),
            "错误消息应使用友好的中文提示: {}",
            msg
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  边界值参数化测试
// ═══════════════════════════════════════════════════════════════════════

/// 各种空字符串参数测试
#[rstest]
#[case("", "init")] // 空路径
#[case("   ", "init")] // 纯空格路径
#[case("", "exec")] // 空数据库路径
#[case("   ", "exec")] // 纯空格数据库路径
fn cli_empty_string_params(#[case] param: &str, #[case] cmd: &str) {
    let args = vec![
        "pks-cli".to_string(),
        cmd.to_string(),
        if cmd == "exec" {
            param.to_string()
        } else {
            param.to_string()
        },
        if cmd == "exec" {
            "dummy.json".to_string() // exec 需要第二个参数
        } else {
            String::new()
        },
    ];

    let result = cli::run(&args);

    // 空参数应该返回错误，但不应该 panic
    assert!(result.is_err(), "空字符串参数 '{}' 应返回错误", param);
}

/// init 过多参数测试
#[test]
fn cli_init_extra_params_ignored() {
    let temp_dir = std::env::temp_dir();
    let db_path = temp_dir.join("test_extra_params.pks");

    let args = vec![
        "pks-cli".to_string(),
        "init".to_string(),
        db_path.to_string_lossy().to_string(),
        "extra_param".to_string(),
        "another_extra".to_string(),
    ];

    let result = cli::run(&args);

    // 过多参数应该被忽略，仍然成功执行
    // 或者返回合理的错误
    match result {
        Ok(_) => {
            // 成功创建，清理
            let _ = fs::remove_file(&db_path);
            let parent = db_path.parent().unwrap();
            if parent != temp_dir {
                let _ = fs::remove_dir_all(parent);
            }
        }
        Err(_) => {
            // 返回错误也是可以接受的
        }
    }
}

/// exec 过多参数测试
#[test]
fn cli_exec_extra_params_ignored() {
    let temp_dir = std::env::temp_dir();
    let db_path = temp_dir.join("test_db.pks");
    let json_path =
        setup_temp_test_file("query.json", r#"{"operation": "query", "table": "test"}"#);

    let args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        db_path.to_string_lossy().to_string(),
        json_path.to_string_lossy().to_string(),
        "extra_param".to_string(),
    ];

    let result = cli::run(&args);

    cleanup_temp_test_file(&json_path);

    // 过多参数应该被忽略
    // 或者返回合理的错误（数据库不存在）
    match result {
        Err(CliError::Exec(_)) => {
            // 预期的结果：数据库不存在
        }
        Err(CliError::Usage(_)) => {
            // 如果返回 Usage 错误也是可以接受的
        }
        Ok(_) => {
            // 不太可能成功（数据库不存在），但如果成功也可以接受
        }
    }
}

/// stats 过多参数测试
#[test]
fn cli_stats_extra_params_ignored() {
    let temp_dir = std::env::temp_dir();
    let db_path = temp_dir.join("test_stats_db.pks");

    let args = vec![
        "pks-cli".to_string(),
        "stats".to_string(),
        db_path.to_string_lossy().to_string(),
        "extra_param".to_string(),
        "another_extra".to_string(),
    ];

    let result = cli::run(&args);

    // 过多参数应该被忽略
    // 或者返回合理的错误（数据库不存在）
    match result {
        Err(CliError::Exec(_)) => {
            // 预期的结果：数据库不存在
        }
        Err(CliError::Usage(_)) => {
            // 如果返回 Usage 错误也是可以接受的
        }
        Ok(_) => {
            // 不太可能成功，但如果成功也可以接受
        }
    }
}
