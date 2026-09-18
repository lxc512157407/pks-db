//! Region 分区管理层
//!
//! 把单 journal 抽象成多 region journal，记录指针从「文件偏移」升级为
//! 「region_id + region 内偏移」，为 Zone Map / 字段索引 / sealed region 打基础

pub mod helpers;
pub mod manager;
pub mod types;
#[cfg(test)]
mod helpers_parse_tests;
#[cfg(test)]
mod types_tests;
pub mod zone_map_pruner;

pub use helpers::{discover_region_ids, pack_record_ptr, region_path, unpack_record_ptr};
pub use manager::RegionManager;
pub use types::*;
pub use zone_map_pruner::ZoneMapPruner;
