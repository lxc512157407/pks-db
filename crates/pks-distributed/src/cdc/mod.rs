//! Change Data Capture（CDC）— 分布式变更数据捕获骨架
//!
//! 遵循 [plans/分布式.md](file:///f:/datachain/pks-db/plans/分布式.md) 设计。
//!
//! ## 设计动机
//!
//! Phase 1/2 中，`ObserverSystem` 仅在单机实例内工作：
//! ```text
//!   Node A: ObserverSystem → 本地观察者回调
//!   Node B: ObserverSystem → 本地观察者回调
//!   （跨节点无事件传播）
//! ```
//!
//! Phase 3/4 存算分离后，计算节点无本地存储，变更事件需从存储节点传播：
//! ```text
//!   Storage Node: DML → PaxBackend → ObserverSystem::dispatch_event()
//!                                  ↓
//!                           CdcChangeSet（一批变更）
//!                                  ↓
//!   Compute Node: CdcStream::pull(since) ← 跨节点事件流
//!   Compute Node: 重放变更 → 更新本地缓存/索引
//! ```
//!
//! ## 与现有基础设施的关系
//!
//! - `ObserverSystem`（[pks-storage/observer.rs](../../pks-storage/src/observer.rs)）: 单机事件源，CDC 订阅其事件并转换为 `CdcChangeSet`
//! - `SharedWal`（Phase 3）: 提供全局 LSN 时间线，CDC 使用 `since_lsn` 保证Exactly-Once
//! - `HlcClock`（[hlc.rs](hlc.rs)）: 提供跨节点逻辑时钟

use std::collections::HashMap;
use std::sync::Arc;

use moka::sync::Cache;
use parking_lot::RwLock;

use crate::distributed::types::NodeId;
use crate::error::PksResult;
use crate::protocol::event::{ChangeEvent, ChangeEventType};
use crate::storage::observer::ObserverSystem;

// ────────────────────────────────────────────────────────────────────────────────
// CdcChangeSet — 一批变更的原子集合
// ────────────────────────────────────────────────────────────────────────────────

/// 变更事件（包装 ObserverSystem 的 ChangeEvent，增加 CDC 元数据）
// ===== 模块拆分（2026-09-26，自原 816 行单文件按层拆出）=====
// 事件类型：CdcEvent/CdcChangeSet/CdcPosition
mod event_types;
// 本地流 + SharedWal 流（CdcStream 实现）
mod streams;
// DistributedCdcManager 管理器
mod manager;

pub use event_types::*;
pub use manager::*;
pub(crate) use streams::*;

#[cfg(test)]
mod tests;
