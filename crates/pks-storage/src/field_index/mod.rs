//! 字段索引 — 封存 Region 内每个索引字段的倒排索引
//!
//! 将 field_value → 记录索引集合（以位图形式）。
//!
//! 查询使用方式：
//!   DSQP filter: { "status": "active" } AND { "category": "electronics" }
//!   → bitmap("status", "active") AND bitmap("category", "electronics")
//!   → 结果位图 → 只读取匹配的记录

mod bitmap;
mod index;
#[cfg(test)]
mod bitmap_index_tests;
pub use bitmap::Bitmap;
pub use index::FieldIndex;
#[cfg(test)]
mod tests;
