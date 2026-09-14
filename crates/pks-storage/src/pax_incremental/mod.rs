//! v3.8 增量检查点 + 双缓冲 PaxBlock
//!
//! 两大创意：
//!
//! 1. 增量检查点 (Incremental Checkpoint)
//!    - 传统：save() 每次重写整个 .pax 文件，1000 块全量刷
//!    - 我们：block_dirty[block_id] 标记脏块，只写脏块到增量文件 (.pax_delta)
//!    - 合并时机：脏块超过阈值或显式调用 compact()
//!    - 收益：update 只改 1 块时，IO 从 1000 块降到 1 块
//!
//! 2. 双缓冲 PaxBlock (Double Buffer)
//!    - 传统：update 持写锁，scan 持读锁，互相阻塞
//!    - 我们：写操作在 Active 缓冲区修改（clone 块），读操作读 Stable 快照
//!    - 快照切换：checkpoint 时 clone Active 到 Stable，读操作在短暂锁保护下选择快照
//!    - 收益：checkpoint 期间读写竞争显著降低

pub mod block_dirty_map;
#[doc(hidden)]
pub mod delta;
pub mod double_buffer;
pub mod incremental_checkpoint;
pub mod stats;

pub use block_dirty_map::BlockDirtyMap;
pub use double_buffer::{DoubleBuffer, DoubleBufferState};
pub use incremental_checkpoint::IncrementalCheckpoint;
pub use stats::IncrementalStats;
#[cfg(test)]
mod incremental_tests;
#[cfg(test)]
mod delta_tests;
