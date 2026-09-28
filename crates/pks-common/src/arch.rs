//! 架构/指令集派发辅助（Plan 收官硬化 · C 任务）
//!
//! # 为什么需要
//!
//! 项目在 x86_64 上用 `is_x86_feature_detected!("avx2")` 等运行时检测分发 SIMD
//! 与标量实现，ARM 上用 NEON。这套派发**只在"支持该指令集的 CPU"上才走 SIMD 路径**，
//! 于是标量兜底路径在正常 CI/夜巡 runner 上**永远不被执行**——一旦标量实现有 bug
//! （与 SIGILL 类硬崩相反，是静默错误），现有矩阵永远测不到。
//!
//! 历史实证：`d734db5d` SIMD SIGILL —— 本机 Zen5 夜巡绿、CI 旧 x86 炸，单平台对
//! 指令集类缺陷天生失明。本模块提供 `PKS_FORCE_SCALAR` 环境变量开关，使 CI 能在真实
//! 硬件上强制走标量兜底，把"降级路径"变成每次都被测的常规路径。
//!
//! # 使用约定
//!
//! 所有 `is_x86_feature_detected!(...)` / `is_aarch64_feature_detected!(...)` 派发点
//! 统一改为：
//!
//! ```ignore
//! if !pks_common::arch::force_scalar() && is_x86_feature_detected!("avx2") {
//!     // SIMD 路径
//! } else {
//!     // 标量兜底
//! }
//! ```
//!
//! 在 pks-common 自身内部用 `crate::arch::force_scalar()`。

/// 是否强制走标量兜底实现。
///
/// 当且仅当环境变量 `PKS_FORCE_SCALAR` 取值为 `"1"` 时返回 `true`。
/// 任何派发点见此信号应跳过 SIMD/NEON，直接走标量实现。
///
/// 用途：CI（`scalar-fallback-tests` job）借此在真实硬件上执行标量兜底路径，
/// 确保降级实现正确——否则该路径在正常 runner 上被 SIMD 掩盖、永不被测。
#[inline]
pub fn force_scalar() -> bool {
    std::env::var("PKS_FORCE_SCALAR").as_deref() == Ok("1")
}
