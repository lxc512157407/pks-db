mod noop;
/// 后台 GC Worker — 自动压缩与清理
///
/// 定期检查已封存 Region 的死数据比例，当比例超过配置阈值时触发压缩。
///
/// 设计要点：
/// - 仅在 Server/Standard 模式下运行（Embedded 跳过以节省 CPU）
/// - 使用 parking_lot::Condvar 实现可中断休眠（shutdown 时可唤醒）
/// - 按命名空间检查：遍历所有表，检查每个已封存的 Region
/// - 发出 tracing 事件以便观测
///
/// 线程安全：通过 Arc 共享 RegionManager，自身无可变状态。
mod worker;

pub use noop::NoopGcWorker;
pub use worker::GcWorker;

// ── 断链测试接回（CR-2026-09-06-OrphanResurrection）──

#[cfg(test)]
#[path = "tests_data_integrity.rs"]
mod tests_data_integrity;
#[cfg(test)]
#[path = "tests_multi_table.rs"]
mod tests_multi_table;

#[cfg(test)]
mod tests_basic;
