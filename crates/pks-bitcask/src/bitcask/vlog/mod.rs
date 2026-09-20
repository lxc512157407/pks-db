//! KV 分离层（WiscKey 风格）vLog 模块
//!
//! 设计：
//! - 大 value（>= SEPARATION_THRESHOLD）写入独立 vLog segment
//! - journal 中只存 VLogRef：[segment_id:u16][vlog_offset:u32][value_len:u32]
//! - 小 value 保持内联存储
//! - 读取时透明：检测到 VLogRef 则从 vLog 读取
//!
//! vLog segment 文件命名：{base}.v{segment_id}.vlog
//! 格式：[value_len:u32][value:N][padding_to_8byte_alignment]

mod manager;
#[cfg(test)]
mod manager_more_tests;
#[cfg(test)]
mod manager_ephemeral_tests;
mod segment;
#[cfg(test)]
mod segment_tests;
mod types;

pub use manager::VLogManager;
pub use segment::ScanMode;
pub use types::{SEPARATION_THRESHOLD, VLOG_REF_SIZE, VLogRef};
