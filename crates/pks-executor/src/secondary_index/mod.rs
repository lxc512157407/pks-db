//! 全局二级索引 — v0.4 三层过滤之第三层
//!
//! 跨 Region 的等值 + 范围查询加速：
//! - HashMap 索引：等值查询 O(1)
//! - BTreeMap 索引：范围查询 O(log n + k)
//!
//! 设计要点：
//! - 每个 Sealed Region 封印时增量构建
//! - record_ptr 编码 (region_id, offset)，支持零拷贝定位
//! - 纯 Rust，无外部依赖

mod equality;
mod global;
mod range;
mod types;

pub use equality::EqualityIndex;
pub use global::GlobalSecondaryIndex;
pub use range::{OrderedFloat, RangeIndex};
pub use types::RecordPtr;

/// 为二级索引生成完全相同的元信息查询方法（铁律 22：消除 equality/range 重复）。
///
/// `EqualityIndex` 与 `RangeIndex` 的 `has_field` / `fields` / `total_entries`
/// 仅依赖外层 `HashMap<String, V>`，实现逐字相同，统一在此生成。
///
/// `remove_ptr` / `remove_region` 因内层容器（HashMap vs BTreeMap）的空桶清理
/// 结构略有差异，不强行抽象，保留在各自 impl 块中以保持可读性。
///
/// 注：使用 `#[macro_export]` 将宏发布到 crate 根，子模块通过
/// `crate::impl_secondary_index_meta_methods!()` 调用，避免 `pub(crate) use`
/// 在子模块中不可见的路径解析问题。
#[macro_export]
macro_rules! impl_secondary_index_meta_methods {
    () => {
        /// 检查某字段是否有索引
        pub fn has_field(&self, field: &str) -> bool {
            self.index.contains_key(field)
        }

        /// 所有已索引字段名
        pub fn fields(&self) -> Vec<&str> {
            self.index.keys().map(|s| s.as_str()).collect()
        }

        /// 条目总数
        pub fn total_entries(&self) -> usize {
            self.index
                .values()
                .map(|m| m.values().map(|v| v.len()).sum::<usize>())
                .sum()
        }
    };
}

// plan41.1 P0 批次C：三件套（equality/range/global）零内嵌测试清偿
#[cfg(test)]
#[path = "gsi_cov_tests.rs"]
mod gsi_cov_tests;
