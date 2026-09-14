/// 分层存储管理器模块
///
/// 管理 PaxBlock 的三层生命周期：
///   - Hot（内存） → Warm（LZ4 压缩） → Cold（磁盘）
///
/// 模块拆分为：
/// - `core`: 结构定义和基础操作
/// - `tier_ops`: 降级/淘汰/晋升操作
/// - `stats`: 统计与维护
mod core;
mod stats;
mod tier_ops;

pub use core::TieredStore;
#[cfg(test)]
mod core_tests;
