//! FFX 向量化执行引擎
//!
//! 提供列式批量处理能力，用于 OLAP 场景的高效过滤和投影。
//! 与 executor 模块互补：executor 处理 DSQP 协议路由，
//! execution 提供底层向量化执行原语。

pub mod ffx_engine;

pub use ffx_engine::{Bitmap, Predicate, batch_evaluate, batch_evaluate_hashmap};
