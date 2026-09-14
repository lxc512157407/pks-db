//! v3.10 三层内存分层存储 (Tiered Memory Store)
//!
//! 创意来源：CPU L1/L2/L3 缓存 + 数据库 Buffer Pool
//!
//! 三层架构：
//!   Hot  (L1) — 原始 PaxBlock，零延迟访问
//!   Warm (L2) — LZ4 压缩的字节，访问需解压（~4GB/s）
//!   Cold (L3) — 磁盘 .pax 文件，访问需 I/O
//!
//! 淘汰策略：
//!   Hot 满 → LRU 降级到 Warm（LZ4 压缩）
//!   Warm 满 → LRU 淘汰到 Cold（写磁盘）
//!   Cold 块被访问 → 提升到 Hot
//!
//! 收益：
//!   - 同样内存预算下，Warm 层可存 3-10x 更多块
//!   - 热点数据永远在 Hot 层，冷数据自动降级
//!   - 适合嵌入式场景（内存紧张但数据量大）

pub mod backends;
pub mod config;
pub mod persistence;
pub mod store;
pub mod warm_block;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod local_file_more_tests;

// 重新导出公共接口，确保对外接口不变
pub use config::{Tier, TieredConfig, TieredStats};
pub use persistence::{BlockHandle, BlockPersistence};
pub use store::TieredStore;
pub use warm_block::{WarmBlock, estimate_blocks_size};
