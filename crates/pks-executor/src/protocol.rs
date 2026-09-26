//! `crate::protocol` 别名模块（自 lib/mod.rs 内联块 1:1 下沉，路径零改动）。

pub use pks_protocol::*;
pub use pks_common::protocol_types::*;
pub use pks_common::change_event::{ChangeEvent, ChangeEventType};
pub mod event {
    pub use pks_common::change_event::*;
}
pub mod audit_log {
    pub use crate::audit::audit_log::*;
}
