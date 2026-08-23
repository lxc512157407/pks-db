/// 紧凑值契约类型已下沉 `pks_common::value`（Plan34：SmallStr/CompactValue/Row
/// 为五域线上值契约）。此处 re-export 保持全库
/// `crate::storage::pks_backend::types::*` 引用零改动。
pub use pks_common::value::{CompactValue, Row, SmallStr};

