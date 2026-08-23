//! PKS-DB 最小 CLI — Plan 10 C1-C4
//!
//! 提供三个子命令：
//! - `pks-cli init <path>`：在 path 处初始化/打开持久化数据库
//! - `pks-cli exec <path> <dsqp.json>`：读取 DSQP JSON 文件并执行，输出响应 JSON
//! - `pks-cli stats <path>`：输出 cache_stats + metrics 快照
//!
//! 设计原则（对标铁律 19）：
//! - 错误信息用户友好（Display），不暴露内部文件路径
//! - 退出码语义：0 成功 / 1 参数错误 / 2 执行失败
//! - 逻辑放在 lib 中（此处），便于集成测试直接调用，避免子进程沙箱限制

use crate::PksDb;
use crate::protocol::{DsqpOperation, DsqpRequest};
use std::path::Path;
use std::process::ExitCode;

/// CLI 入口：解析命令行参数并执行对应子命令。
///
/// 供 `src/cli/main.rs`（bin target）直接调用。
pub fn entry() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError::Usage(msg)) => {
            eprintln!("usage error: {}", msg);
            eprintln!();
            print_usage();
            ExitCode::from(1)
        }
        Err(CliError::Exec(msg)) => {
            eprintln!("execution failed: {}", msg);
            ExitCode::from(2)
        }
    }
}

/// CLI 错误分类（对应退出码）
#[derive(Debug)]
pub enum CliError {
    /// 参数缺失/格式错误（退出码 1）
    Usage(String),
    /// 数据库执行失败（退出码 2）
    Exec(String),
}

/// 解析并分发子命令。
///
/// 供集成测试直接调用（不经过子进程），验证参数解析和错误处理。
pub fn run(args: &[String]) -> Result<(), CliError> {
    if args.len() < 2 {
        return Err(CliError::Usage("missing subcommand".into()));
    }
    match args[1].as_str() {
        "init" => cmd_init(args),
        "exec" => cmd_exec(args),
        "stats" => cmd_stats(args),
        "--help" | "-h" => {
            print_usage();
            Ok(())
        }
        other => Err(CliError::Usage(format!("unknown subcommand '{}'", other))),
    }
}

/// `pks-cli init <path>` — 初始化/打开持久化数据库
pub fn cmd_init(args: &[String]) -> Result<(), CliError> {
    let path = args
        .get(2)
        .ok_or_else(|| CliError::Usage("init requires a <path> argument".into()))?;
    require_nonempty_path(path, "init")?;
    let db_path = Path::new(path);

    // 只创建父目录（如 pks-cli init /a/b/c/db 时确保 /a/b/c 存在）。
    // 不创建 db_path 本身：Bitcask 的 region 0 journal 就是这个路径（文件，非目录），
    // 若先 mkdir 会导致 Windows os error 5（目录不能当文件 open）。
    if let Some(parent) = db_path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        std::fs::create_dir_all(parent).map_err(|e| {
            CliError::Exec(format!(
                "cannot create directory '{}': {}",
                parent.display(),
                friendly_io_err(&e)
            ))
        })?;
    }

    let db =
        PksDb::open_path(db_path).map_err(|e| CliError::Exec(format!("failed to open database: {}", e)))?;

    println!("initialized PKS-DB database: {}", path);
    println!("registered tables: {}", db.list_tables().len());
    Ok(())
}

/// `pks-cli exec <path> <dsqp.json>` — 执行 DSQP JSON 文件
pub fn cmd_exec(args: &[String]) -> Result<(), CliError> {
    let path = args
        .get(2)
        .ok_or_else(|| CliError::Usage("exec requires a <path> argument".into()))?;
    require_nonempty_path(path, "exec")?;
    let json_file = args
        .get(3)
        .ok_or_else(|| CliError::Usage("exec requires a <dsqp.json> argument".into()))?;
    require_nonempty_path(json_file, "exec-json")?;

    let json_file_path = Path::new(json_file);
    let json_filename = json_file_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("<query file>");

    let json_str = std::fs::read_to_string(json_file_path).map_err(|e| {
        CliError::Exec(format!(
                "cannot read query file '{}': {}",
            json_filename,
            friendly_io_err(&e)
        ))
    })?;

    let req: DsqpRequest = serde_json::from_str(&json_str)
        .map_err(|e| CliError::Exec(format!("failed to parse DSQP JSON: {}", e)))?;

    let db = PksDb::open_path(Path::new(path))
        .map_err(|e| CliError::Exec(format!("failed to open database: {}", e)))?;

    // CLI 是本机管理工具：以超管身份执行（等价 psql 本地超管语义）。
    // 🔴-18.99/S23.1 fail-closed 后匿名 DML 一律 PermissionDenied，
    // CLI 无会话/凭据面，显式注入 super_admin 主体。
    let resp = crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("pks-cli")),
        None,
        || db.execute(&req),
    )
    .map_err(|e| CliError::Exec(format!("execution failed: {}", e)))?;

    // 显式刷盘，确保跨进程数据持久化（Drop 也会 flush，但显式调用可捕获错误）
    db.flush()
        .map_err(|e| CliError::Exec(format!("flush failed: {}", e)))?;

    let output = serde_json::to_string_pretty(&resp)
        .map_err(|e| CliError::Exec(format!("failed to serialize response: {}", e)))?;
    println!("{}", output);
    Ok(())
}

/// `pks-cli stats <path>` — 输出 cache_stats + metrics
pub fn cmd_stats(args: &[String]) -> Result<(), CliError> {
    let path = args
        .get(2)
        .ok_or_else(|| CliError::Usage("stats requires a <path> argument".into()))?;
    require_nonempty_path(path, "stats")?;
    let db_path = Path::new(path);

    // Bug #2 修复：stats命令不应该自动创建数据库
    // 如果数据库文件不存在，应该返回错误而非自动创建
    if !db_path.exists() {
        return Err(CliError::Exec(format!(
            "database does not exist: {}",
            db_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("<invalid filename>")
        )));
    }

    let db =
        PksDb::open_path(db_path).map_err(|e| CliError::Exec(format!("failed to open database: {}", e)))?;

    let cache = db.cache_stats();
    let tables = db.list_tables();

    // 通过 DSQP Metrics 操作获取实例级计数器
    let metrics_req = DsqpRequest {
        operation: DsqpOperation::Metrics,
        ..Default::default()
    };
    // 同 cmd_exec：CLI 以超管身份执行（fail-closed 后匿名 Metrics 会被拒）
    let metrics_resp = crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("pks-cli")),
        None,
        || db.execute(&metrics_req),
    )
    .map_err(|e| CliError::Exec(format!("failed to get metrics: {}", e)))?;

    println!("=== PKS-DB status ===");
    println!("path: {}", path);
    println!("registered tables: {} ({})", tables.len(), tables.join(", "));
    println!("cache entries: {}", cache.entries);
    println!("cache hits: {}", cache.total_hits);
    if let Some(row) = metrics_resp.data.first() {
        println!(
            "total queries: {}",
            row.get("query_count").and_then(|v| v.as_u64()).unwrap_or(0)
        );
        println!(
            "total errors: {}",
            row.get("error_count").and_then(|v| v.as_u64()).unwrap_or(0)
        );
        println!(
            "average latency: {} us",
            row.get("avg_latency_us")
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
        );
    }
    Ok(())
}

/// 打印用法信息（输出到 stderr）
pub fn print_usage() {
    eprintln!("PKS-DB v{} minimal CLI", crate::PKS_DB_VERSION);
    eprintln!();
    eprintln!("usage:");
    eprintln!("  pks-cli init <path>            initialize/open a persistent database");
    eprintln!("  pks-cli exec <path> <dsqp.json> execute a DSQP JSON file");
    eprintln!("  pks-cli stats <path>           print cache and metrics status");
}

/// 校验路径参数非空（🟠-1 修复：空/纯空白路径会导致 PksDb::open_path("") 在
/// Windows 上退化为当前目录，误操作生产数据）。
fn require_nonempty_path(path: &str, cmd: &str) -> Result<(), CliError> {
    if path.trim().is_empty() {
        return Err(CliError::Usage(format!(
            "{} requires a non-empty <path> argument (got empty string)",
            cmd
        )));
    }
    Ok(())
}

/// 将 std::io::Error 转为用户友好消息（不暴露内部文件路径/系统调用细节）
fn friendly_io_err(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "path does not exist".into(),
        std::io::ErrorKind::PermissionDenied => "permission denied".into(),
        std::io::ErrorKind::AlreadyExists => "path already exists and is not empty".into(),
        _ => e.to_string(),
    }
}

#[cfg(test)]
mod cli_boundary_tests;

#[cfg(test)]
mod cli_tests;

#[cfg(test)]
mod round18_cli_boundary_tests;

#[cfg(test)]
mod round30_cli_boundary_tests;

#[cfg(test)]
mod cli_round17_boundary_tests;

