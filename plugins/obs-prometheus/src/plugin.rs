//! PrometheusPlugin：可观测性插件入口
//!
//! 实现 [`ObservabilityPlugin`] trait，注册名 `"observability:pks.prometheus"`。
//! 遵循 [Plan 18 §18.1.1 命名规范](../../plans/plan18.md)：
//! `<category>:<vendor>.<name>` 格式。

use pks_db::plugin::observability::ObservabilityPlugin;
use pks_db::plugin::registry::{Plugin, PluginCategory};

use crate::exporter::PrometheusExporter;

/// Prometheus 指标导出插件
///
/// 将 PKS-DB 的 `PksMetrics` 快照转换为 Prometheus 0.0.4 文本格式，
/// 供 Prometheus / Grafana 等监控系统抓取。
///
/// # 使用示例
///
/// ```no_run
/// use pks_plugin_obs_prometheus::PrometheusPlugin;
/// use pks_db::metrics::MetricsSnapshot;
///
/// let plugin = PrometheusPlugin::new();
/// let snap = MetricsSnapshot {
///     query_count: 100,
///     error_count: 5,
///     total_latency_us: 500_000,
///     ..Default::default()
/// };
/// let prom_text = plugin.export(&snap);
/// ```
pub struct PrometheusPlugin {
    exporter: PrometheusExporter,
}

impl Default for PrometheusPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl PrometheusPlugin {
    /// 创建 Prometheus 插件实例
    pub fn new() -> Self {
        Self {
            exporter: PrometheusExporter::new(),
        }
    }

    /// 导出指标快照为 Prometheus 文本格式
    pub fn export(&self, snapshot: &pks_db::metrics::MetricsSnapshot) -> String {
        self.exporter.render(snapshot)
    }
}

impl Plugin for PrometheusPlugin {
    /// 插件唯一名称（Plan 18 三段式格式）
    fn name(&self) -> &str {
        "observability:pks.prometheus"
    }

    fn version(&self) -> (u32, u32, u32) {
        (0, 1, 0)
    }

    fn category(&self) -> PluginCategory {
        PluginCategory::Observability
    }
}

impl ObservabilityPlugin for PrometheusPlugin {
    fn observer_name(&self) -> &str {
        "prometheus"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 验证 name() 符合 Plan 18 三段式命名规范
    #[test]
    fn name_follows_plan18_naming_convention() {
        let plugin = PrometheusPlugin::new();
        let name = plugin.name();

        assert!(
            name.starts_with("observability:"),
            "name 应以 'observability:' 开头，实际为 {name}"
        );
        assert!(
            name.contains(":pks."),
            "name 应包含 ':pks.' 厂商标识，实际为 {name}"
        );
        assert_eq!(name, "observability:pks.prometheus");
    }

    /// version() 返回语义化版本
    #[test]
    fn version_is_semver() {
        let plugin = PrometheusPlugin::new();
        assert_eq!(plugin.version(), (0, 1, 0));
    }

    /// category 必须是 Observability
    #[test]
    fn category_is_observability() {
        let plugin = PrometheusPlugin::new();
        assert_eq!(plugin.category(), PluginCategory::Observability);
    }

    /// observer_name 标识提供者
    #[test]
    fn observer_name_is_prometheus() {
        let plugin = PrometheusPlugin::new();
        assert_eq!(plugin.observer_name(), "prometheus");
    }

    /// Default trait 等价于 new()
    #[test]
    fn default_equals_new() {
        let a = PrometheusPlugin::default();
        let b = PrometheusPlugin::new();
        assert_eq!(a.name(), b.name());
        assert_eq!(a.version(), b.version());
    }

    /// export() 端到端：插件入口能正确导出 Prometheus 格式
    #[test]
    fn export_produces_valid_prometheus_output() {
        let plugin = PrometheusPlugin::new();
        let snap = pks_db::metrics::MetricsSnapshot {
            query_count: 42,
            error_count: 3,
            total_latency_us: 210_000,
            ..Default::default()
        };
        let out = plugin.export(&snap);

        assert!(out.contains("pks_db_queries_total 42"));
        assert!(out.contains("pks_db_errors_total 3"));
        assert!(out.contains("# TYPE pks_db_queries_total counter"));
        assert!(out.contains("# TYPE pks_db_query_latency_us_avg gauge"));
    }
}
