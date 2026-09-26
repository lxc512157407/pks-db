//! 性能指标收集模块
//!
//! 收集系统运行的关键性能指标

use crate::monitoring::histogram::LatencyHistogram;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

// ===== 模块拆分（2026-09-26，自原 800 行单文件按层拆出）=====
// 慢查询日志（SlowQueryRecord/SlowQueryLog）
mod slow_log;
// 性能计量（PerformanceMetrics/QueryTypeStats + Default）
mod perf_metrics;
// 快照与健康状态类型
mod snapshot;
// MonitoringSystem 主系统
mod monitoring_system;

pub use monitoring_system::*;
pub use perf_metrics::*;
pub use snapshot::*;
pub use slow_log::*;

#[cfg(test)]
mod slow_query_tests;
#[cfg(test)]
mod performance_metrics_tests;
