//! DSQP v1.5 Pipeline JSON 结构化条件（WhenCondition）
//!
//! （Plan34 S3-b 预清：已下沉 pks-common::pipeline_types，原位 re-export
//! 保持 `crate::storage::pipeline_condition::X` 零改动。）

pub use pks_common::pipeline_types::{ConditionNode, WhenCondition};
