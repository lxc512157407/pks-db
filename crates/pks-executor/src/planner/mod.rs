/// 查询规划器 — 将 DSQP 请求编译为最优执行计划
///
/// ## 核心功能
/// - **代价估算** — 基于统计信息（行数、索引可用性）选择最优扫描路径
/// - **JOIN 规划** — 多表 JOIN 顺序优化（贪心 + 动态规划混合）
/// - **索引选择** — 自动判断使用字段索引、全文索引或向量索引
/// - **Zone Cache** — 基于 Zone Map 的分区裁剪
///
/// ## 架构
/// - `planner_core` — 主规划器，生成 `QueryPlan`
/// - `types` — 计划相关类型：`IndexLookupResult`, `JoinStep`, `QueryPlan`
pub mod planner_core;
pub mod types;

#[cfg(test)]
mod tests_advanced;
#[cfg(test)]
mod tests_basic;
#[cfg(test)]
mod tests_edge_cases;
#[cfg(test)]
mod tests_zone_cache;
#[cfg(test)]
mod planner_snapshot_tests;

pub use planner_core::QueryPlanner;
pub use types::{IndexLookupResult, JoinStep, QueryPlan};
