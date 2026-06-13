/// Adaptive Storage Strategy for PKS-DB v0.5.
///
/// 核心思想：PKS-DB 运行在异构设备上 — 从树莓派到 NVMe 服务器。
/// 统一的存储策略不够优化，因此根据设备能力自动选择最佳策略。
///
/// 此模块：
/// 1. 启动时检测设备能力（CPU 核心数、内存、存储类型）
/// 2. 选择最佳 StorageProfile（Embedded / Standard / Server）
/// 3. 每个 profile 有不同的 Region/GC/Flush/Index 设置
/// 4. 可通过环境变量 PKSDB_PROFILE 覆盖

mod profile;

pub use profile::{
    StorageProfile, ResolvedConfig, FlushStrategy,
    DeviceCapabilities, StorageType,
    global_config, set_global_config,
};

#[cfg(test)]
#[path = "../storage_strategy_tests.rs"]
mod storage_strategy_tests;
