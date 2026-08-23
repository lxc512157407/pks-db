//! 变更事件（Plan34 S3-a5：ChangeEvent 已下沉 pks-common，原位 re-export
//! 保持全库 `crate::protocol::event::` / `crate::protocol::ChangeEvent` 零改动）。

pub use pks_common::change_event::{ChangeEvent, ChangeEventType};
