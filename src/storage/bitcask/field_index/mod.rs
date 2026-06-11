/// 字段索引模块
///
/// 基于 Posting List 的等值查询索引（后续可替换为 Roaring Bitmap）
///
/// 设计：
/// - field_name → FieldPostingIndex
/// - FieldPostingIndex 内部：field_value → HashSet<record_ptr>
/// - 支持 AND / OR / NOT 的集合交并差
/// - 仅对 indexed 字段构建
///
/// 对接路径：
/// - 写入时：insert() 更新索引（Active Region）
/// - 删除时：remove() 从索引移除
/// - 查询时：query_eq() / query_and() / query_or() / query_not()
/// - compact 后：clear() + rebuild_from_records() 重建
mod posting;
mod bincode_cursor;
mod normalize;
mod manager;

pub use posting::FieldPostingIndex;
pub use manager::FieldIndexManager;
pub(crate) use normalize::normalize_field_value;

#[cfg(test)]
mod posting_tests;
#[cfg(test)]
mod manager_tests;
#[cfg(test)]
mod manager_extra_tests;
#[cfg(test)]
mod query_tests;
#[cfg(test)]
mod stress_tests;
