/// RegionManager 模块
///
/// 管理 Region 的打开、追加、读取、轮转、封印等操作。
/// 模块拆分为：
/// - `core`: 结构定义和初始化
/// - `ops`: 追加/读取/同步等操作
/// - `rotate`: 轮转和封印逻辑
mod core;
pub mod ops;
mod rotate;

#[cfg(test)]
mod manager_tests;

pub use core::RegionManager;
