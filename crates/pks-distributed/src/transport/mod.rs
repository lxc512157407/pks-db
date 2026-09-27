//! 传输抽象域（transport.rs 目录化 1:1 下沉）。

//! 复制传输抽象 trait
//!
//! 遵循 [plans/分布式.md §四-4.2](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 设计
//!
//! `ReplicationTransport` 是 Raft 节点间通信的网络抽象层。具体实现可以是：
//! - gRPC (tonic) — 生产环境推荐
//! - 内存通道 — 单进程测试用
//! - 直接函数调用 — 单节点 passthrough
//!
//! 抽象层使得 Raft 逻辑与网络传输解耦，便于测试和替换。

use std::sync::Arc;
use std::time::Duration;

use super::types::{NodeId, RaftLogEntry};

mod messages;
mod stats;
mod trait_def;

pub use messages::*;
pub use stats::*;
pub use trait_def::*;

#[cfg(test)]
mod tests;
