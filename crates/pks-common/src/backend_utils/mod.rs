//! PKS-DB 后端契约纯件（Plan34 S3-c 批2A：自 root src/pks_backend 下沉）
//!
//! serialize / timestamp / transaction / utils（filter/project/update）——
//! bitcask 家族与 pax 后端共同消费的后端契约面，依赖仅本 crate
//! value/binary_codec/error/protocol_types，随 binary_codec 同层下沉。

pub mod serialize;
pub mod timestamp;
pub mod transaction;
pub mod utils;

pub use timestamp::TimestampOracle;
pub use transaction::{IsolationLevel, Transaction, TransactionStatus};
pub use utils::{apply_update_operation_to_value, eval_filter_op, eval_filter_op_logical, filter_rows, project_fields};
