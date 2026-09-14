//! Phase 2: Multi-Raft 分片路由器
//!
//! 遵循 [plans/分布式.md §三-3.2](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 核心设计
//!
//! - **ShardRouter**：根据 table + shard_key + 分片策略 → target (ShardId, NodeId)
//! - **亲和性分片**：相关表同分片，JOIN 零跨网络
//! - **默认策略**：未配置亲和组 → 按主键哈希分片
//! - **与 Phase 1 兼容**：Phase 1 单分片扩展为 Phase 2 多分片时，ShardRouter 插入 RemoteShardBackend
//!
//! ## 使用方式
//!
//! ```rust
//! let router = ShardRouter::new(ShardConfig::default(), shard_map, affinity_groups);
//! let (shard_id, leader_node) = router.route("users", 42);
//! ```
//!
//! 第十五拆（shard_router.rs 783 → 4 文件目录）：
//! - `types`：分片标识/策略/配置/亲和组/Placement/Map
//! - `router`：ShardRouter 核心路由实现 + fnv_hash
//! - `builders`：build_default_shard_map / build_load_aware_shard_map
//! - `tests`：单元测试

use parking_lot::RwLock;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::types::{NodeAddr, NodeId};

pub use builders::{build_default_shard_map, build_load_aware_shard_map};
pub use router::ShardRouter;
pub use types::{AffinityGroup, ShardConfig, ShardId, ShardMap, ShardPlacement, ShardStrategy};

mod builders;
#[cfg(test)]
mod builders_tests;
#[cfg(test)]
mod types_tests;
mod router;
#[cfg(test)]
mod tests;
mod types;
