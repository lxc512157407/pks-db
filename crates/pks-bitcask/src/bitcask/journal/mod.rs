//! WAL 日志 + mmap 零拷贝读路径
//!
//! 改进自 emdb store.rs：
//! 1. 不依赖 fsys crate，直接使用 std::fs + memmap2，代码更简洁可控
//! 2. 真正的 group commit：批量写入 + 单次 fsync（emdb 的 Group 退化为 OnEachFlush）
//! 3. 使用 arc_swap 实现 mmap 无锁读取（emdb 用 RwLock<Arc<Mmap>>）
//! 4. Region-ready：文件路径支持 region 分段

mod core;
mod reader;
mod types;

// 重导出所有被外部引用的公共类型（WriteBackend 供 vlog 复用——Plan 42 统一后端枚举）
pub use types::{AllocatedOffset, BatchResult, DurableOffset, Journal, MmapState, SyncPolicy, WriteBackend};
#[cfg(test)]
mod reader_tests;
#[cfg(test)]
mod core_swap_tests;
#[cfg(test)]
mod types_more_tests;
