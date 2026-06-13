/// 全局二级索引 — v0.4 三层过滤之第三层
///
/// 跨 Region 的等值 + 范围查询加速：
/// - HashMap 索引：等值查询 O(1)
/// - BTreeMap 索引：范围查询 O(log n + k)
///
/// 设计要点：
/// - 每个 Sealed Region 封印时增量构建
/// - record_ptr 编码 (region_id, offset)，支持零拷贝定位
/// - 纯 Rust，无外部依赖

mod types;
mod equality;
mod range;
mod global;

pub use types::RecordPtr;
pub use equality::EqualityIndex;
pub use range::{RangeIndex, OrderedFloat};
pub use global::GlobalSecondaryIndex;

#[cfg(test)]
#[path = "../secondary_index_tests.rs"]
mod secondary_index_tests;
