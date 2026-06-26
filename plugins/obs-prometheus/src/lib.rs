//! Prometheus 指标导出插件（Plan 18 Phase 9）
//!
//! 将 PKS-DB 的 [`PksMetrics`] 快照转换为 **Prometheus 0.0.4 文本格式**，
//! 供 Prometheus / Grafana / VictoriaMetrics 等主流监控系统抓取。
//!
//! ## 导出的指标
//!
//! | Prometheus 指标名 | 类型 | 来源字段 |
//! |-------------------|------|---------|
//! | `pks_db_queries_total` | counter | `query_count` |
//! | `pks_db_errors_total` | counter | `error_count` |
//! | `pks_db_query_latency_us_total` | counter | `total_latency_us` |
//! | `pks_db_query_latency_us_avg` | gauge | `avg_latency_us()` |
//!
//! ## 启用方式
//!
//! 本插件为独立 crate，零密码学依赖，无循环依赖风险。
//! 可直接通过 `--manifest-path plugins/obs-prometheus/Cargo.toml` 编译。
//!
//! ## 设计参考
//!
//! - [Plan 18 §Phase 9](../../plans/plan18.md)
//! - [Plan 10 §10.4 Tier 2](../../plans/plan10.md)
//! - [Prometheus exposition format](https://prometheus.io/docs/instrumenting/exposition_formats/)

pub mod exporter;
pub mod plugin;

pub use exporter::PrometheusExporter;
pub use plugin::PrometheusPlugin;
