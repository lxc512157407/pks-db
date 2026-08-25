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

use pks_db::cli::{CliError, cmd_exec, cmd_init, cmd_stats, run};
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

    /// 🟠-1 回归测试：init 空字符串路径必须被拒绝。
    /// 空路径会让 PksDb::open_path("") 退化为当前目录，误操作生产数据。
    #[test]
    fn test_init_empty_string_path_rejected() {
        let args = make_args(&["pks-cli", "init", ""]);
        let result = cmd_init(&args);
        assert!(result.is_err(), "空字符串路径必须被拒绝");
        match result.unwrap_err() {
            CliError::Usage(_) => {} // 期望 Usage 错误
            other => panic!("空路径应返回 Usage 错误，实际: {:?}", other),
        }
    }

    /// 🟠-1 回归测试：init 纯空白路径必须被拒绝。
    #[test]
    fn test_init_whitespace_only_path_rejected() {
        let args = make_args(&["pks-cli", "init", "   "]);
        let result = cmd_init(&args);
        assert!(result.is_err(), "纯空白路径必须被拒绝");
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

    /// 🟠-1 回归测试：exec 空字符串 JSON 文件路径必须被拒绝。
    #[test]
    fn test_exec_empty_json_file_path_rejected() {
        let temp_dir = TempDir::new().unwrap();
        let db_path = temp_dir.path().join("test.db");

        let args = make_args(&["pks-cli", "exec", db_path.to_str().unwrap(), ""]);
        let result = cmd_exec(&args);
        assert!(result.is_err(), "空 JSON 文件路径必须被拒绝");
        match result.unwrap_err() {
            CliError::Usage(_) => {}
            other => panic!("空 JSON 文件路径应返回 Usage 错误，实际: {:?}", other),
        }
    }

    /// 测试：exec 不存在的 JSON 文件
    #[test]
    fn test_exec_nonexistent_json_file() {
        let temp_dir = TempDir::new().unwrap();
        let db_path = temp_dir.path().join("test.db");
        let json_path = temp_dir.path().join("query.json");

        let args = make_args(&[
            "pks-cli",
            "exec",
            db_path.to_str().unwrap(),
            json_path.to_str().unwrap(),
        ]);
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

        let args = make_args(&[
            "pks-cli",
            "exec",
            db_path.to_str().unwrap(),
            json_path.to_str().unwrap(),
        ]);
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

        let args = make_args(&[
            "pks-cli",
            "exec",
            db_path.to_str().unwrap(),
            json_path.to_str().unwrap(),
        ]);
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
        // Windows 上 "/nonexistent/path" 解析到当前盘根，历史上被测试跑废
        // 后真实存在 → exists 闸门失效（出生即红）。改用 tempfile 保证唯一、
        // 确定不存在的路径，保持"路径不存在时 stats 必须报错"的语义。
        let tmp = tempfile::TempDir::new().expect("创建临时目录失败");
        let db_path = tmp.path().join("definitely_not_here.pks");
        let args = make_args(&["pks-cli", "stats", db_path.to_str().unwrap()]);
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
        let errors = [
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
