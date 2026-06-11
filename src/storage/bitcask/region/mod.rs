/// Region 分区管理层
///
/// 把单 journal 抽象成多 region journal，记录指针从「文件偏移」升级为
/// 「region_id + region 内偏移」，为 Zone Map / 字段索引 / sealed region 打基础

mod types;
mod manager;
mod helpers;

#[cfg(test)]
mod tests_basic;
#[cfg(test)]
mod tests_zone;
#[cfg(test)]
mod tests_integration;

pub use types::*;
pub use manager::RegionManager;
pub use helpers::{pack_record_ptr, unpack_record_ptr, region_path, discover_region_ids};
