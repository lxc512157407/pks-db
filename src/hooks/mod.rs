//! 统一钩子体系 —— Plan34 S5-批A 后的薄转发层
//!
//! hooks 域（契约 + 具体插件 adapters/write_logger）已整体迁
//! `pks-engine`（crates/pks-engine/src/hooks），此处保持全库
//! `crate::hooks::{HookRegistry, AccessCtx, ...}` 引用零改动。

pub use pks_engine::hooks::*;
