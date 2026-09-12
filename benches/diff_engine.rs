//! TPC-H 内部双引擎对拍（plan41 V2）
//!
//! 薄 wrapper：复用 tpch_bench.rs 的 TPCH_DIFF=1 实现（同数据同 SQL，
//! PKS 路径 vs DataFusion 裸地板逐单元格比对，数值容差 1e-9）。
//!
//! 运行：
//!   cargo bench --features manual-bench,sql-full --bench diff_engine -- --nocapture
//!
//! nightly_watch entry：
//!   Run-Guarded "tpch_diff" "cargo bench --features manual-bench,sql-full --bench diff_engine -- --nocapture"

fn main() {
    // 委托给 tpch_bench 的 TPCH_DIFF 模式（同一套实体/生成器/diff 逻辑，零重复）。
    let mut cmd = std::process::Command::new("cargo");
    cmd.env("TPCH_DIFF", "1")
        .current_dir(std::env::current_dir().expect("cwd"))
        .args([
            "bench",
            "--features",
            "manual-bench,sql-full",
            "--bench",
            "tpch_bench",
            "--",
            "--nocapture",
        ]);
    let status = cmd.status().expect("spawn cargo bench tpch_bench (TPCH_DIFF=1)");
    std::process::exit(status.code().unwrap_or(1));
}
