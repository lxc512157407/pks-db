//! PKS-DB 引擎 —— Plan34 S5-批A 后的薄转发层
//!
//! engine 域已整体迁 `pks-engine`（crates/pks-engine，含 hooks 具体插件
//! + plugin 实现域），此处保持全库 `crate::engine::X` 引用零改动。
//! 符号面按全库消费实测：PksDb（44 处）/PksDbBuilder/learner/顶层散符号。

pub use pks_engine::learner;
pub use pks_engine::{
    ConfigHolder, NoopUnifiedLearner, PksDb, PksDbBuilder, TableStatsSnapshot, UnifiedLearner,
    revert_failed_fields,
};
