// 测试退出码的实际行为
use pks_db::cli::{CliError, run};
use std::path::Path;

fn args(cmd: &str, subargs: &[&str]) -> Vec<String> {
    let mut v = vec![cmd.to_string()];
    v.extend(subargs.iter().map(|s| s.to_string()));
    v
}

#[test]
fn test_exit_code_behavior() {
    // 测试未知子命令
    let usage_err = run(&args("pks-cli", &["unknown"]));
    println!("Unknown subcommand result: {:?}", usage_err);

    // 测试不存在的路径
    let exec_err = run(&args("pks-cli", &["init", "/nonexistent/path"]));
    println!("Nonexistent path result: {:?}", exec_err);

    // 测试相对路径
    let exec_err2 = run(&args("pks-cli", &["init", "nonexistent/path"]));
    println!("Relative nonexistent path result: {:?}", exec_err2);
}
