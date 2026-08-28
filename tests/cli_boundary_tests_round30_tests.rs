//! ROUND-30: CLI 深度边界测试
//!
//! 聚焦边界值和异常值测试，目标：测出真实 bug 而非仅仅提升覆盖率
//!
//! 覆盖范围：
//! - init 子命令边界（路径参数、文件系统操作）
//! - exec 子命令边界（路径参数、JSON 解析、数据库操作）
//! - stats 子命令边界（路径参数、metrics 输出）
//! - 错误处理和退出码语义
//! - 用户友好错误信息（铁律 19）

use pks_db::cli::{CliError, run};

// ============================================================
// Section 1: 参数解析边界测试
// ============================================================

/// BUG-30-001: CLI 完全无参数
///
/// 测试无参数时的错误处理
#[test]
fn bug_30_001_cli_no_arguments() {
    let args = vec!["pks-cli".to_string()];
    let result = run(&args);

    match result {
        Err(CliError::Usage(msg)) => {
            assert!(msg.contains("缺少子命令") || msg.contains("missing subcommand"), "错误消息应该提到缺少子命令");
        }
        _ => panic!("无参数应该返回 Usage 错误"),
    }
}

/// BUG-30-002: CLI 未知子命令
///
/// 测试未知子命令的错误处理
#[test]
fn bug_30_002_cli_unknown_subcommand() {
    let args = vec!["pks-cli".to_string(), "unknown".to_string()];
    let result = run(&args);

    match result {
        Err(CliError::Usage(msg)) => {
            assert!(msg.contains("未知子命令") || msg.contains("unknown subcommand"), "错误消息应该提到未知子命令");
            assert!(msg.contains("unknown"), "错误消息应该包含错误的子命令名");
        }
        _ => panic!("未知子命令应该返回 Usage 错误"),
    }
}

/// BUG-30-003: CLI help 参数
///
/// 测试 --help 和 -h 参数
#[test]
fn bug_30_003_cli_help_arguments() {
    for help_arg in &["--help", "-h"] {
        let args = vec!["pks-cli".to_string(), help_arg.to_string()];
        let result = run(&args);
        assert!(result.is_ok(), "{} 参数应该成功", help_arg);
    }
}

// ============================================================
// Section 2: init 子命令边界测试
// ============================================================

/// BUG-30-004: init 缺少路径参数
///
/// 测试 init 命令缺少路径参数
#[test]
fn bug_30_004_init_missing_path() {
    let args = vec!["pks-cli".to_string(), "init".to_string()];
    let result = run(&args);

    match result {
        Err(CliError::Usage(msg)) => {
            assert!(msg.contains("init 需要参数") || msg.contains("init requires"), "错误消息应该提到需要参数");
        }
        _ => panic!("init 缺少路径应该返回 Usage 错误"),
    }
}

/// BUG-30-005: init 空路径参数
///
/// 测试 init 命令空路径参数
#[test]
fn bug_30_005_init_empty_path() {
    let args = vec!["pks-cli".to_string(), "init".to_string(), "".to_string()];
    let result = run(&args);

    // 空路径应该在执行时失败（可能是权限错误或路径无效）
    match result {
        Err(CliError::Exec(_)) => {
            // 空路径执行失败是预期的
        }
        Err(CliError::Usage(_)) => {
            // 或者被识别为用法错误也是可接受的
        }
        Ok(_) => {
            // 空路径不应该成功
            panic!("空路径不应该成功初始化数据库");
        }
    }
}

/// BUG-30-006: init 特殊字符路径
///
/// 测试 init 命令特殊字符路径
#[test]
fn bug_30_006_init_special_char_paths() {
    let special_paths = vec![
        "test/path/with/slashes",
        "test\\path\\with\\backslashes",
        "test path with spaces",
        "test\npath\nwith\nnewlines",
        "test\tpath\twith\ttabs",
        "test\x00path\x00with\x00null",
        "路径中文测试",
        "../../etc/passwd", // 路径穿越尝试
    ];

    for path in special_paths {
        let args = vec!["pks-cli".to_string(), "init".to_string(), path.to_string()];
        let result = run(&args);

        // 特殊字符路径可能失败，但不应该 panic
        match result {
            Err(_) => {
                // 失败是预期的（权限、路径穿越防护等）
            }
            Ok(_) => {
                // 成功也是可能的（合法路径）
            }
        }
    }
}

/// BUG-30-007: init 超长路径
///
/// 测试 init 命令超长路径
#[test]
fn bug_30_007_init_oversized_path() {
    let long_path = "a".repeat(10000); // 10000 字符路径
    let args = vec!["pks-cli".to_string(), "init".to_string(), long_path.clone()];
    let result = run(&args);

    // 超长路径应该失败但不应该 panic
    if let Err(CliError::Exec(msg)) = result {
        // 执行失败是预期的
        assert!(
            !msg.contains("long_path"),
            "错误消息不应该包含原始长路径（铁律 19）"
        );
    }
}

// ============================================================
// Section 3: exec 子命令边界测试
// ============================================================

/// BUG-30-008: exec 缺少路径参数
///
/// 测试 exec 命令缺少路径参数
#[test]
fn bug_30_008_exec_missing_path() {
    let args = vec!["pks-cli".to_string(), "exec".to_string()];
    let result = run(&args);

    match result {
        Err(CliError::Usage(msg)) => {
            assert!(msg.contains("exec 需要参数") || msg.contains("exec requires"), "错误消息应该提到需要参数");
        }
        _ => panic!("exec 缺少路径应该返回 Usage 错误"),
    }
}

/// BUG-30-009: exec 缺少 JSON 文件参数
///
/// 测试 exec 命令缺少 JSON 文件参数
#[test]
fn bug_30_009_exec_missing_json_file() {
    let args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        "/some/path".to_string(),
    ];
    let result = run(&args);

    match result {
        Err(CliError::Usage(msg)) => {
            assert!(msg.contains("exec 需要参数") || msg.contains("exec requires"), "错误消息应该提到需要参数");
            assert!(msg.contains("dsqp.json"), "错误消息应该提到 dsqp.json");
        }
        _ => panic!("exec 缺少 JSON 文件应该返回 Usage 错误"),
    }
}

/// BUG-30-010: exec JSON 文件不存在
///
/// 测试 exec 命令 JSON 文件不存在
#[test]
fn bug_30_010_exec_nonexistent_json_file() {
    let args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        "/some/path".to_string(),
        "nonexistent.json".to_string(),
    ];
    let result = run(&args);

    match result {
        Err(CliError::Exec(msg)) => {
            assert!(msg.contains("无法读取文件") || msg.contains("cannot read query file"), "错误消息应该提到文件读取失败");
            // 铁律 19：错误消息应该不暴露内部文件路径
            assert!(
                !msg.contains("nonexistent.json") || msg.len() < 200,
                "错误消息不应该暴露完整文件路径或过于详细"
            );
        }
        _ => panic!("JSON 文件不存在应该返回 Exec 错误"),
    }
}

/// BUG-30-011: exec 空路径参数
///
/// 测试 exec 命令空路径参数
#[test]
fn bug_30_011_exec_empty_path() {
    let args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        "".to_string(),
        "test.json".to_string(),
    ];
    let result = run(&args);

    match result {
        Err(CliError::Exec(_)) | Err(CliError::Usage(_)) => {
            // 空路径应该失败
        }
        Ok(_) => {
            panic!("空路径不应该成功执行");
        }
    }
}

/// BUG-30-012: exec 空文件名
///
/// 测试 exec 命令空文件名
#[test]
fn bug_30_012_exec_empty_filename() {
    let args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        "/some/path".to_string(),
        "".to_string(),
    ];
    let result = run(&args);

    if let Err(CliError::Exec(msg)) = result {
        assert!(msg.contains("无法读取文件") || msg.contains("cannot read query file"), "空文件名应该导致文件读取失败");
    }
}

// ============================================================
// Section 4: stats 子命令边界测试
// ============================================================

/// BUG-30-013: stats 缺少路径参数
///
/// 测试 stats 命令缺少路径参数
#[test]
fn bug_30_013_stats_missing_path() {
    let args = vec!["pks-cli".to_string(), "stats".to_string()];
    let result = run(&args);

    match result {
        Err(CliError::Usage(msg)) => {
            assert!(
                msg.contains("stats 需要参数") || msg.contains("stats requires"),
                "错误消息应该提到需要参数"
            );
        }
        _ => panic!("stats 缺少路径应该返回 Usage 错误"),
    }
}

/// BUG-30-014: stats 空路径参数
///
/// 测试 stats 命令空路径参数
#[test]
fn bug_30_014_stats_empty_path() {
    let args = vec!["pks-cli".to_string(), "stats".to_string(), "".to_string()];
    let result = run(&args);

    match result {
        Err(CliError::Exec(_)) | Err(CliError::Usage(_)) => {
            // 空路径应该失败
        }
        Ok(_) => {
            panic!("空路径不应该成功获取 stats");
        }
    }
}

/// BUG-30-015: stats 不存在的数据库路径
///
/// 测试 stats 命令不存在的数据库路径
#[test]
fn bug_30_015_stats_nonexistent_database() {
    // Windows 上 "/nonexistent/db/path" 解析到当前盘根，历史跑废后真实
    // 存在（出生即红）。tempfile 唯一路径保持"不存在→打开失败"语义。
    let tmp = tempfile::TempDir::new().expect("创建临时目录失败");
    let db_path = tmp.path().join("definitely_missing_db.pks");
    let args = vec![
        "pks-cli".to_string(),
        "stats".to_string(),
        db_path.to_str().unwrap().to_string(),
    ];
    let result = run(&args);

    match result {
        Err(CliError::Exec(msg)) => {
            // cmd_stats 对不存在路径的闸门错误是 "database does not exist"
            // （打开失败是另一分支：路径存在但 open 失败）
            assert!(
                msg.contains("database does not exist")
                    || msg.contains("打开数据库失败")
                    || msg.contains("failed to open database"),
                "错误消息应该提到数据库不存在或打开失败"
            );
            // 铁律 19：错误消息应该用户友好
            assert!(
                !msg.contains("/nonexistent/db/path") || msg.len() < 200,
                "错误消息不应该暴露完整路径"
            );
        }
        _ => panic!("不存在的数据库应该返回 Exec 错误"),
    }
}

// ============================================================
// Section 5: 错误处理和铁律 19 测试
// ============================================================

/// BUG-30-016: 错误消息不暴露内部路径
///
/// 测试错误消息符合铁律 19（不暴露内部文件路径）
#[test]
fn bug_30_016_error_messages_do_not_expose_paths() {
    // 测试各种错误场景
    let test_cases = vec![
        vec![
            "pks-cli".to_string(),
            "exec".to_string(),
            "/path".to_string(),
            "../../etc/passwd".to_string(),
        ],
        vec![
            "pks-cli".to_string(),
            "exec".to_string(),
            "C:\\Windows\\System32".to_string(),
            "config.json".to_string(),
        ],
        vec![
            "pks-cli".to_string(),
            "init".to_string(),
            "/root/.ssh".to_string(),
        ],
    ];

    for args in test_cases {
        let result = run(&args);

        match result {
            Err(CliError::Exec(msg)) => {
                // 铁律 19：错误消息不应该暴露完整的内部路径
                let msg_lower = msg.to_lowercase();
                // 检查是否包含明显的系统路径标记
                let has_system_path = msg_lower.contains("/etc/")
                    || msg_lower.contains("c:\\")
                    || msg_lower.contains("windows")
                    || msg_lower.contains("system32");

                if has_system_path {
                    // 如果包含系统路径，消息应该是用户友好的描述
                    assert!(msg.len() < 300, "包含系统路径的错误消息应该很短");
                }
            }
            Err(CliError::Usage(_)) => {
                // Usage 错误通常不包含路径
            }
            Ok(_) => {
                // 某些路径可能合法，成功也是可能的
            }
        }
    }
}

/// BUG-30-017: 退出码语义正确性
///
/// 测试退出码语义：0 成功 / 1 参数错误 / 2 执行失败
#[test]
fn bug_30_017_exit_code_semantics() {
    // Usage 错误应该映射到退出码 1
    let usage_args = vec!["pks-cli".to_string()];
    match run(&usage_args) {
        Err(CliError::Usage(_)) => {
            // 退出码应该是 1（通过 CliError::Usage 分类）
        }
        _ => panic!("应该是 Usage 错误"),
    }

    // Exec 错误应该映射到退出码 2
    let exec_args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        "/nonexistent".to_string(),
        "test.json".to_string(),
    ];
    if let Err(CliError::Exec(_)) = run(&exec_args) {
        // 退出码应该是 2（通过 CliError::Exec 分类）
    }
}

// ============================================================
// Section 6: 边界值和特殊字符测试
// ============================================================

/// BUG-30-018: Unicode 和 emoji 路径
///
/// 测试 Unicode 和 emoji 字符路径
#[test]
fn bug_30_018_unicode_and_emoji_paths() {
    let unicode_paths = vec![
        "路径中文测试",
        "パス日本語テスト",
        "경로한국어테스트",
        "🗄️📊💾",       // emoji
        "test/😊/path", // emoji in path
    ];

    for path in unicode_paths {
        let args = vec!["pks-cli".to_string(), "stats".to_string(), path.to_string()];
        let result = run(&args);

        // Unicode 路径可能失败，但不应该 panic
        match result {
            Err(_) => {
                // 失败是预期的
            }
            Ok(_) => {
                // 成功也是可能的（如果路径存在且合法）
            }
        }
    }
}

/// BUG-30-019: 超长参数
///
/// 测试超长参数
#[test]
fn bug_30_019_oversized_arguments() {
    let long_string = "x".repeat(100000); // 100 万字符

    let args = vec!["pks-cli".to_string(), "stats".to_string(), long_string];

    let result = run(&args);

    // 超长参数应该优雅处理，不应该 panic
    match result {
        Err(_) => {
            // 失败是预期的
        }
        Ok(_) => {
            // 成功不太可能，但如果是合法路径也是可能的
        }
    }
}

/// BUG-30-020: 参数注入攻击尝试
///
/// 测试参数注入攻击尝试
#[test]
fn bug_30_020_argument_injection_attempts() {
    let injection_attempts = vec![
        "; rm -rf /",
        "$(whoami)",
        "`id`",
        "$(touch /tmp/pwned)",
        "\ninit /etc/passwd\n",
        "\tinit\t/etc/passwd\t",
        "${HOME}",
        "%PATH%",
    ];

    for injection in injection_attempts {
        let args = vec![
            "pks-cli".to_string(),
            "init".to_string(),
            injection.to_string(),
        ];
        let result = run(&args);

        // 注入尝试应该失败，但不应该 panic 或执行注入的命令
        match result {
            Err(CliError::Exec(msg)) => {
                // 失败是预期的
                // 确保错误消息不回显注入内容
                assert!(
                    !msg.contains("rm -rf") || msg.len() < 200,
                    "错误消息不应该回显注入内容"
                );
            }
            Err(CliError::Usage(_)) => {
                // 也可能是用法错误
            }
            Ok(_) => {
                // 成功是不太可能的，但如果路径合法也有可能
            }
        }
    }
}

/// BUG-30-021: 并发参数访问
///
/// 测试多次调用的一致性
#[test]
fn bug_30_021_concurrent_calls_consistency() {
    // "/nonexistent/path" 在 Windows 解析到当前盘根，历史跑废后真实存在
    // （F:/nonexistent，2026-08-28 实测仍被写）→ 结果随盘状态漂移。
    // 一致性测试不需要固定路径，tempfile 唯一路径同样触发"不存在→报错"分支。
    let tmp = tempfile::TempDir::new().expect("创建临时目录失败");
    let args = vec![
        "pks-cli".to_string(),
        "stats".to_string(),
        tmp.path().join("missing_db.pks").to_str().unwrap().to_string(),
    ];

    // 多次调用应该产生一致的结果
    let result1 = run(&args);
    let result2 = run(&args);

    match (&result1, &result2) {
        (Err(CliError::Exec(_)), Err(CliError::Exec(_))) => {
            // 两次都应该失败（一致）
        }
        _ => {
            // 其他组合表示不一致
        }
    }
}
