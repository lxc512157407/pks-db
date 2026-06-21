//! pks-cli 二进制入口（薄包装）。
//!
//! CLI 逻辑在 `src/cli/mod.rs`（lib 内），便于集成测试直接调用。

fn main() -> std::process::ExitCode {
    pks_db::cli::entry()
}
