//! pks-obs — PKS-DB 运行时观测件（Plan34 S1）
//!
//! 内容：metrics（实例级查询指标）/ monitoring（MonitoringSystem/直方图/
//! 结构化日志/tracer/Prometheus 导出）/ net_guard·net_guard_core（SSRF
//! 防护 IP 校验）/ k8s（Operator 侧）。
//!
//! 定位（plan34 §6）：运行时观测件**不进 pks-common**（防 god-crate），
//! 独立成 crate；仅依赖 pks-common（error）与轻量第三方件。
//!
//! 根包经原位薄 re-export（src/metrics.rs 等）保持全库
//! `crate::metrics`/`crate::net_guard`/`crate::monitoring`/`crate::k8s`
//! 路径零改动。

pub mod k8s;
pub mod metrics;
pub mod monitoring;
pub mod net_guard;
pub mod net_guard_core;

pub use metrics::{MetricsSnapshot, PksMetrics};
