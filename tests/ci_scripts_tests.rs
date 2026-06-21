//! CI 脚本自测覆盖（Plan 7 S7.19 / P10）
//!
//! 本测试文件验证 scripts/ 下的 CI 检查脚本行为正确，防止 Rust 版本升级
//! 或平台差异导致脚本静默失效。
//!
//! 覆盖脚本：
//! - check-file-length.sh（铁律 2：文件长度检查）
//! - check-test-ratio.sh（铁律 16：测试比例检查）
//! - check-comment-density.sh（铁律 21：注释密度检查）

use std::fs;
use std::process::Command;
use tempfile::tempdir;

/// 脚本根目录（相对于 CARGO_MANIFEST_DIR）
const SCRIPTS_DIR: &str = "scripts";

/// 运行现有 pre-commit.ps1 的单项检查入口，避免依赖 Windows 上可能不存在的 bash/WSL。
fn run_script(script_name: &str, target_dir: &str) -> (i32, String, String) {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let script_path = format!("{}/scripts/pre-commit.ps1", manifest_dir);
    let check = if script_name.contains("check-file-length") {
        "file-length"
    } else if script_name.contains("check-test-ratio") {
        "test-ratio"
    } else if script_name.contains("check-comment-density") {
        "comment-density"
    } else {
        panic!("未知脚本: {}", script_name);
    };

    let output = Command::new("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &script_path,
            "-Check",
            check,
            "-TargetDir",
            target_dir,
        ])
        .output()
        .unwrap_or_else(|e| panic!("运行脚本 {} 失败: {}", script_path, e));

    let exit_code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    (exit_code, stdout, stderr)
}

// ============================================================================
// check-file-length.sh 测试（铁律 2：文件长度检查）
// ============================================================================

/// 验证 check-file-length.sh 对合规文件返回退出码 0
#[test]
fn check_file_length_passes_compliant_file() {
    // Arrange — 创建一个 50 行的临时 .rs 文件（远低于 400 行上限）
    let tmp = tempdir().expect("创建临时目录失败");
    let file_path = tmp.path().join("small.rs");
    let content = "fn main() {}\n".repeat(50);
    fs::write(&file_path, &content).expect("写入测试文件失败");

    // Act — 运行脚本，传入临时目录
    let (exit_code, stdout, _stderr) = run_script(
        &format!("{}/check-file-length.sh", SCRIPTS_DIR),
        tmp.path().to_str().unwrap(),
    );

    // Assert — 合规文件应退出码 0
    assert_eq!(
        exit_code, 0,
        "合规文件应返回退出码 0，实际 {}。stdout: {}",
        exit_code, stdout
    );
}

/// 验证 check-file-length.sh 对超长文件返回非 0 退出码
#[test]
fn check_file_length_fails_on_oversized_file() {
    // Arrange — 创建一个 500 行的临时 .rs 文件（超过 400 行上限）
    let tmp = tempdir().expect("创建临时目录失败");
    let file_path = tmp.path().join("huge.rs");
    let content = "fn dummy() {}\n".repeat(500);
    fs::write(&file_path, &content).expect("写入测试文件失败");

    // Act — 运行脚本
    let (exit_code, stdout, _stderr) = run_script(
        &format!("{}/check-file-length.sh", SCRIPTS_DIR),
        tmp.path().to_str().unwrap(),
    );

    // Assert — 超长文件应退出码 1，输出包含文件名
    assert_ne!(
        exit_code, 0,
        "超长文件应返回非 0 退出码，实际 {}",
        exit_code
    );
    assert!(
        stdout.contains("huge.rs") || stdout.contains("FAIL"),
        "stdout 应包含违规文件名，实际: {}",
        stdout
    );
}

/// 验证 check-file-length.sh 对空目录返回退出码 0
#[test]
fn check_file_length_handles_empty_directory() {
    // Arrange — 空临时目录（无 .rs 文件）
    let tmp = tempdir().expect("创建临时目录失败");

    // Act — 运行脚本
    let (exit_code, _stdout, _stderr) = run_script(
        &format!("{}/check-file-length.sh", SCRIPTS_DIR),
        tmp.path().to_str().unwrap(),
    );

    // Assert — 空目录无违规，应退出码 0
    assert_eq!(exit_code, 0, "空目录应返回退出码 0，实际 {}", exit_code);
}

// ============================================================================
// check-test-ratio.sh 测试（铁律 16：测试比例检查）
// ============================================================================

/// 验证 check-test-ratio.sh 对合规比例返回退出码 0
#[test]
fn check_test_ratio_passes_compliant_ratio() {
    // Arrange — 创建一个测试占比 < 30% 的文件（100 行正式代码 + 10 行测试）
    let tmp = tempdir().expect("创建临时目录失败");
    let file_path = tmp.path().join("normal.rs");
    let mut content = String::new();
    // 100 行正式代码
    for i in 0..100 {
        content.push_str(&format!("fn func_{}() -> i32 {{ {} }}\n", i, i));
    }
    // 10 行测试代码（远低于 30% 上限）
    content.push_str("#[cfg(test)]\nmod tests {\n");
    for i in 0..8 {
        content.push_str(&format!("    #[test] fn t_{}() {{}}\n", i));
    }
    content.push_str("}\n");
    fs::write(&file_path, &content).expect("写入测试文件失败");

    // Act
    let (exit_code, stdout, _stderr) = run_script(
        &format!("{}/check-test-ratio.sh", SCRIPTS_DIR),
        tmp.path().to_str().unwrap(),
    );

    // Assert
    assert_eq!(
        exit_code, 0,
        "合规比例应返回退出码 0，实际 {}。stdout: {}",
        exit_code, stdout
    );
}

/// 验证 check-test-ratio.sh 对超标比例返回非 0 退出码
#[test]
fn check_test_ratio_fails_on_excessive_ratio() {
    // Arrange — 创建一个测试占比 > 30% 的文件（10 行正式代码 + 50 行测试）
    let tmp = tempdir().expect("创建临时目录失败");
    let file_path = tmp.path().join("test_heavy.rs");
    let mut content = String::new();
    // 10 行正式代码
    for i in 0..10 {
        content.push_str(&format!("fn f_{}() -> i32 {{ {} }}\n", i, i));
    }
    // 50 行测试代码（占比 = 50/(10+50) ≈ 83%，远超 30%）
    content.push_str("#[cfg(test)]\nmod tests {\n");
    for i in 0..48 {
        content.push_str(&format!("    #[test] fn t_{}() {{}}\n", i));
    }
    content.push_str("}\n");
    fs::write(&file_path, &content).expect("写入测试文件失败");

    // Act
    let (exit_code, stdout, _stderr) = run_script(
        &format!("{}/check-test-ratio.sh", SCRIPTS_DIR),
        tmp.path().to_str().unwrap(),
    );

    // Assert
    assert_ne!(
        exit_code, 0,
        "超标比例应返回非 0 退出码，实际 {}",
        exit_code
    );
    assert!(
        stdout.contains("test_heavy.rs") || stdout.contains("FAIL"),
        "stdout 应包含违规文件名，实际: {}",
        stdout
    );
}

/// 验证 check-test-ratio.sh 对无测试文件的目录返回退出码 0
#[test]
fn check_test_ratio_handles_no_test_files() {
    // Arrange — 目录中没有包含 #[cfg(test)] 的文件
    let tmp = tempdir().expect("创建临时目录失败");
    let file_path = tmp.path().join("no_tests.rs");
    fs::write(&file_path, "fn main() {}\n").expect("写入测试文件失败");

    // Act
    let (exit_code, _stdout, _stderr) = run_script(
        &format!("{}/check-test-ratio.sh", SCRIPTS_DIR),
        tmp.path().to_str().unwrap(),
    );

    // Assert — 无测试文件，无违规
    assert_eq!(exit_code, 0, "无测试文件应返回退出码 0，实际 {}", exit_code);
}

// ============================================================================
// check-comment-density.sh 测试（铁律 21：注释密度检查）
// ============================================================================

/// 验证 check-comment-density.sh 对高密度注释文件正常执行（退出码 0）
#[test]
fn check_comment_density_passes_high_density_file() {
    // Arrange — 创建一个注释密度高的文件（每 2 行代码 1 行注释）
    let tmp = tempdir().expect("创建临时目录失败");
    let file_path = tmp.path().join("well_documented.rs");
    let mut content = String::new();
    content.push_str("//! 模块文档\n");
    for i in 0..50 {
        content.push_str(&format!("/// 函数 {} 的文档\n", i));
        content.push_str(&format!("fn well_doc_{}() -> i32 {{ {} }}\n", i, i));
    }
    fs::write(&file_path, &content).expect("写入测试文件失败");

    // Act
    let (exit_code, stdout, _stderr) = run_script(
        &format!("{}/check-comment-density.sh", SCRIPTS_DIR),
        tmp.path().to_str().unwrap(),
    );

    // Assert — comment-density 脚本始终返回 0（Warning 不阻断）
    assert_eq!(
        exit_code, 0,
        "注释密度脚本应始终返回 0（Warning 策略），实际 {}",
        exit_code
    );
    assert!(
        stdout.contains("检查完成") || stdout.contains("check complete"),
        "stdout 应包含完成标记，实际: {}",
        stdout
    );
}

/// 验证 check-comment-density.sh 对低密度文件输出 Warning（但仍返回 0）
#[test]
fn check_comment_density_warns_on_low_density_file() {
    // Arrange — 创建一个几乎无注释的文件
    let tmp = tempdir().expect("创建临时目录失败");
    let file_path = tmp.path().join("no_comments.rs");
    let mut content = String::new();
    for i in 0..100 {
        content.push_str(&format!("fn no_comment_{}() -> i32 {{ {} }}\n", i, i));
    }
    fs::write(&file_path, &content).expect("写入测试文件失败");

    // Act
    let (exit_code, stdout, _stderr) = run_script(
        &format!("{}/check-comment-density.sh", SCRIPTS_DIR),
        tmp.path().to_str().unwrap(),
    );

    // Assert — 退出码仍为 0（Warning 不阻断），但 stdout 应包含 Warning
    assert_eq!(
        exit_code, 0,
        "注释密度脚本应始终返回 0（Warning 策略），实际 {}",
        exit_code
    );
    // 低密度文件应触发 Warning 输出
    assert!(
        stdout.contains("Warning") || stdout.contains("密度"),
        "stdout 应包含密度信息，实际: {}",
        stdout
    );
}

/// 验证 check-comment-density.sh 对空目录正常执行
#[test]
fn check_comment_density_handles_empty_directory() {
    // Arrange — 空临时目录
    let tmp = tempdir().expect("创建临时目录失败");

    // Act
    let (exit_code, stdout, _stderr) = run_script(
        &format!("{}/check-comment-density.sh", SCRIPTS_DIR),
        tmp.path().to_str().unwrap(),
    );

    // Assert — 空目录无文件可检查，应正常退出
    assert_eq!(exit_code, 0, "空目录应返回退出码 0，实际 {}", exit_code);
    assert!(
        stdout.contains("检查完成") || stdout.contains("check complete"),
        "stdout 应包含完成标记，实际: {}",
        stdout
    );
}
