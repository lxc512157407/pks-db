//! Prometheus 文本格式导出器
//!
//! 实现 [`MetricsSnapshot`] → Prometheus 0.0.4 文本格式的转换。
//! 不依赖任何外部 Prometheus 库（纯字符串拼接），保持零外部依赖。

use pks_db::metrics::MetricsSnapshot;

/// Prometheus 指标导出器
///
/// 将 [`MetricsSnapshot`] 转换为 Prometheus 0.0.4 文本格式。
/// 线程安全（无内部状态），可全局复用单例。
#[derive(Debug, Clone, Default)]
pub struct PrometheusExporter;

impl PrometheusExporter {
    /// 创建导出器实例
    pub fn new() -> Self {
        Self
    }

    /// 将 [`MetricsSnapshot`] 渲染为 Prometheus 0.0.4 文本格式
    ///
    /// 输出格式（每行以 `\n` 结尾，末尾不含多余空行）：
    ///
    /// ```text
    /// # HELP pks_db_queries_total Total number of DSQP queries processed.
    /// # TYPE pks_db_queries_total counter
    /// pks_db_queries_total 12345
    /// # HELP pks_db_errors_total Total number of failed DSQP queries.
    /// # TYPE pks_db_errors_total counter
    /// pks_db_errors_total 42
    /// # HELP pks_db_query_latency_us_total Cumulative query latency in microseconds.
    /// # TYPE pks_db_query_latency_us_total counter
    /// pks_db_query_latency_us_total 987654321
    /// # HELP pks_db_query_latency_us_avg Average query latency in microseconds.
    /// # TYPE pks_db_query_latency_us_avg gauge
    /// pks_db_query_latency_us_avg 8000
    /// ```
    pub fn render(&self, snapshot: &MetricsSnapshot) -> String {
        let avg = snapshot.avg_latency_us();
        format!(
            "# HELP pks_db_queries_total Total number of DSQP queries processed.\n\
             # TYPE pks_db_queries_total counter\n\
             pks_db_queries_total {q}\n\
             # HELP pks_db_errors_total Total number of failed DSQP queries.\n\
             # TYPE pks_db_errors_total counter\n\
             pks_db_errors_total {e}\n\
             # HELP pks_db_query_latency_us_total Cumulative query latency in microseconds.\n\
             # TYPE pks_db_query_latency_us_total counter\n\
             pks_db_query_latency_us_total {t}\n\
             # HELP pks_db_query_latency_us_avg Average query latency in microseconds.\n\
             # TYPE pks_db_query_latency_us_avg gauge\n\
             pks_db_query_latency_us_avg {a}\n",
            q = snapshot.query_count,
            e = snapshot.error_count,
            t = snapshot.total_latency_us,
            a = avg,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 正常值：非零快照渲染正确
    #[test]
    fn render_normal_snapshot() {
        let snap = MetricsSnapshot {
            query_count: 100,
            error_count: 5,
            total_latency_us: 500_000,
        };
        let out = PrometheusExporter::new().render(&snap);

        // 四组 HELP/TYPE/value 全部出现
        assert!(out.contains("# HELP pks_db_queries_total "));
        assert!(out.contains("# TYPE pks_db_queries_total counter"));
        assert!(out.contains("pks_db_queries_total 100"));

        assert!(out.contains("# TYPE pks_db_errors_total counter"));
        assert!(out.contains("pks_db_errors_total 5"));

        assert!(out.contains("# TYPE pks_db_query_latency_us_total counter"));
        assert!(out.contains("pks_db_query_latency_us_total 500000"));

        // avg = 500000 / 100 = 5000
        assert!(out.contains("# TYPE pks_db_query_latency_us_avg gauge"));
        assert!(out.contains("pks_db_query_latency_us_avg 5000"));
    }

    /// 边界：全零快照（无查询）
    #[test]
    fn render_zero_snapshot() {
        let snap = MetricsSnapshot::default();
        let out = PrometheusExporter::new().render(&snap);

        assert!(out.contains("pks_db_queries_total 0"));
        assert!(out.contains("pks_db_errors_total 0"));
        assert!(out.contains("pks_db_query_latency_us_total 0"));
        // avg 除零保护 → 0
        assert!(out.contains("pks_db_query_latency_us_avg 0"));
    }

    /// 边界：query_count=0 但 latency>0（异常但不应 panic）
    #[test]
    fn render_division_by_zero_protection() {
        let snap = MetricsSnapshot {
            query_count: 0,
            error_count: 0,
            total_latency_us: 999,
        };
        let out = PrometheusExporter::new().render(&snap);
        // avg 应为 0（除零保护）
        assert!(out.contains("pks_db_query_latency_us_avg 0"));
    }

    /// Prometheus 格式合规：每行以 \n 结尾，末尾无多余空行
    #[test]
    fn format_trailing_newline_no_trailing_blank() {
        let snap = MetricsSnapshot {
            query_count: 1,
            error_count: 0,
            total_latency_us: 10,
        };
        let out = PrometheusExporter::new().render(&snap);
        assert!(out.ends_with('\n'), "应以 \\n 结尾");
        assert!(!out.ends_with("\n\n"), "末尾不应有多余空行");
    }

    /// 大数值（u64::MAX）不溢出
    #[test]
    fn render_large_values() {
        let snap = MetricsSnapshot {
            query_count: u64::MAX,
            error_count: u64::MAX,
            total_latency_us: u64::MAX,
        };
        let out = PrometheusExporter::new().render(&snap);
        assert!(out.contains(&format!("pks_db_queries_total {}", u64::MAX)));
        assert!(out.contains(&format!("pks_db_errors_total {}", u64::MAX)));
    }
}
