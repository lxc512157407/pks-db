mod meta;
mod sorted_index;
/// Region 类型定义模块
///
/// 包含 Zone Map、排序索引、元数据等核心类型定义。
/// 模块拆分为：
/// - `zone_map`: Zone Map 相关类型
/// - `sorted_index`: 排序索引和学习索引
/// - `meta`: Region 元数据和常量
mod zone_map;

pub use meta::{RegionMeta, RegionState, DEFAULT_MAX_REGION_BYTES, OFFSET_MASK};
pub use sorted_index::SortedFieldIndex;
pub use zone_map::{FieldRange, FieldZoneMap, KeyZoneMap};
