/// PKS-DB 工具函数模块
///
/// 提供通用工具函数：过滤、投影、更新操作、通配符匹配等。
/// 模块拆分为：
/// - `filter`: 行过滤和过滤操作求值
/// - `project`: 字段投影和值转换
/// - `update`: 更新操作和快照键解析
pub mod filter;
pub mod project;
pub mod update;

// 重导出所有公共函数
pub use filter::{filter_rows, eval_filter_op};
pub(crate) use filter::wildcard_match;
pub use project::{values_to_compact, project_fields};
pub use update::{apply_update_operation_to_value, parse_snapshot_key};
