//! Montgomery CIOS 乘法模块
//!
//! - `cios_core.rs`: 核心实现（≤400 行，不含 benchmark）
//! - `cios_bmi2.rs`: BMI2+ADX 自动优化版
//! - `cios_bench.rs`: Micro-benchmark（对比 Rust baseline/blocked asm/bmi2_adx）
//!
//! 拆分自原始 cios.rs（Plan 21 Phase 1，铁律 2）。

#[path = "cios_core.rs"]
mod cios_core;

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[path = "cios_bmi2.rs"]
mod cios_bmi2;

#[cfg(all(
    test,
    feature = "manual-bench",
    target_arch = "x86_64",
    target_env = "msvc"
))]
#[path = "cios_bench.rs"]
mod cios_bench;

pub use cios_core::{
    from_montgomery, montgomery_mul_cios, montgomery_mul_cios_asm_experiment,
    montgomery_mul_cios_blocked_experiment, montgomery_mul_cios_rust_baseline, montgomery_sqr_cios,
    to_montgomery,
};
