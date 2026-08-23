/// Decimal 共享工具已下沉 `pks_common::decimal`（Plan34：被 storage/executor/
/// datafusion/distributed 四域引用的定点数纯函数契约）。此处 re-export 保持
/// 全库 `crate::storage::pks_backend::decimal::*` 引用零改动。
pub use pks_common::decimal::{format_decimal_i128, parse_decimal_to_i128, rescale_i128};
