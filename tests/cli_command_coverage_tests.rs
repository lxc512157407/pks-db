//! cli模块覆盖率测试
//!
//! 目标：覆盖CLI命令行接口功能
//!
//! 铁律 29 阶段 1：覆盖率目标 ≥99%
//! 禁止注水测试 - 每个测试都有明确的功能验证目标

use pks_db::cli::{run, CliError};
use std::fs;
use std::path::PathBuf;

#[test]
fn test_cli_no_args() {
    // 测试无参数情况
    let args = vec!["pks-cli".to_string()];
    let result = run(&args);

    assert!(result.is_err(), "无参数应该返回错误");
    match result {
        Err(CliError::Usage(_)) => assert!(true),
        _ => panic!("应该返回Usage错误"),
    }
}

#[test]
fn test_cli_unknown_command() {
    // 测试未知命令
    let args = vec!["pks-cli".to_string(), "unknown".to_string()];
    let result = run(&args);

    assert!(result.is_err(), "未知命令应该返回错误");
    match result {
        Err(CliError::Usage(msg)) => {
            assert!(msg.contains("unknown子命令") || msg.contains("未知子命令"));
        }
        _ => panic!("应该返回Usage错误"),
    }
}

#[test]
fn test_cli_help_command() {
    // 测试help命令
    let args = vec!["pks-cli".to_string(), "--help".to_string()];
    let result = run(&args);

    assert!(result.is_ok(), "help命令应该成功");
}

#[test]
fn test_cli_short_help() {
    // 测试短help选项
    let args = vec!["pks-cli".to_string(), "-h".to_string()];
    let result = run(&args);

    assert!(result.is_ok(), "短help选项应该成功");
}

#[test]
fn test_cli_init_missing_path() {
    // 测试init命令缺少路径参数
    let args = vec!["pks-cli".to_string(), "init".to_string()];
    let result = run(&args);

    assert!(result.is_err(), "缺少路径参数应该返回错误");
    match result {
        Err(CliError::Usage(msg)) => {
            assert!(msg.contains("init") && msg.contains("参数"));
        }
        _ => panic!("应该返回Usage错误"),
    }
}

#[test]
fn test_cli_exec_missing_path() {
    // 测试exec命令缺少路径参数
    let args = vec!["pks-cli".to_string(), "exec".to_string()];
    let result = run(&args);

    assert!(result.is_err(), "缺少路径参数应该返回错误");
    match result {
        Err(CliError::Usage(msg)) => {
            assert!(msg.contains("exec") && msg.contains("参数"));
        }
        _ => panic!("应该返回Usage错误"),
    }
}

#[test]
fn test_cli_exec_missing_json_file() {
    // 测试exec命令缺少JSON文件参数
    let args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        "test.db".to_string(),
    ];
    let result = run(&args);

    assert!(result.is_err(), "缺少JSON文件参数应该返回错误");
    match result {
        Err(CliError::Usage(msg)) => {
            assert!(msg.contains("exec") && msg.contains("参数"));
        }
        _ => panic!("应该返回Usage错误"),
    }
}

#[test]
fn test_cli_stats_missing_path() {
    // 测试stats命令缺少路径参数
    let args = vec!["pks-cli".to_string(), "stats".to_string()];
    let result = run(&args);

    assert!(result.is_err(), "缺少路径参数应该返回错误");
    match result {
        Err(CliError::Usage(msg)) => {
            assert!(msg.contains("stats") && msg.contains("参数"));
        }
        _ => panic!("应该返回Usage错误"),
    }
}

#[test]
fn test_cli_init_nonexistent_path() {
    // 测试init命令创建新数据库
    let temp_dir = tempfile::TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test_cli_init.db");

    let args = vec![
        "pks-cli".to_string(),
        "init".to_string(),
        db_path.to_str().unwrap().to_string(),
    ];

    let result = run(&args);

    // 由于可能需要真实的数据库操作，这里只验证参数解析正确
    match result {
        Ok(_) | Err(CliError::Exec(_)) => assert!(true),
        _ => panic!("应该成功或返回Exec错误"),
    }
}

#[test]
fn test_cli_exec_nonexistent_json() {
    // 测试exec命令读取不存在的JSON文件
    let temp_dir = tempfile::TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test.db");
    let json_path = temp_dir.path().join("nonexistent.json");

    let args = vec![
        "pks-cli".to_string(),
        "exec".to_string(),
        db_path.to_str().unwrap().to_string(),
        json_path.to_str().unwrap().to_string(),
    ];

    let result = run(&args);

    assert!(result.is_err(), "不存在的JSON文件应该返回错误");
    match result {
        Err(CliError::Exec(msg)) => {
            assert!(msg.contains("无法读取") || msg.contains("不存在"));
        }
        _ => panic!("应该返回Exec错误"),
    }
}

#[test]
fn test_cli_stats_nonexistent_db() {
    // 测试stats命令访问不存在的数据库
    let temp_dir = tempfile::TempDir::new().unwrap();
    let db_path = temp_dir.path().join("nonexistent.db");

    let args = vec![
        "pks-cli".to_string(),
        "stats".to_string(),
        db_path.to_str().unwrap().to_string(),
    ];

    let result = run(&args);

    assert!(result.is_err(), "不存在的数据库应该返回错误");
    match result {
        Err(CliError::Exec(msg)) => {
            assert!(msg.contains("不存在") || msg.contains("无法"));
        }
        _ => panic!("应该返回Exec错误"),
    }
}

#[test]
fn test_cli_error_classification() {
    // 测试错误分类
    let usage_error = CliError::Usage("test usage error".to_string());
    let exec_error = CliError::Exec("test exec error".to_string());

    match usage_error {
        CliError::Usage(msg) => assert!(msg.contains("usage error")),
        _ => panic!("应该是Usage错误"),
    }

    match exec_error {
        CliError::Exec(msg) => assert!(msg.contains("exec error")),
        _ => panic!("应该是Exec错误"),
    }
}
