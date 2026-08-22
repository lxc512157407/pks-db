/// PKS-DB 自研 Bitcask 存储引擎
///
/// 基于 emdb 设计思想自行实现，关键改进：
/// - 真正的 group commit
/// - Region-ready 分区架构
/// - overflow 退化机制
/// - ArcSwap 无锁 mmap 读取
/// - 更紧凑的记录格式（ns_id u16, key_len u16）
/// - 字段索引（Posting List，后续可替换为 Roaring Bitmap）
/// - KV 分离（WiscKey 风格，大 value 写入 vLog segment）
pub mod core;
pub mod cpu_cache;
pub mod engine;
pub mod field_index;
pub mod format;
pub mod index;
pub mod journal;
pub mod loom_tests;
pub mod region;
pub mod vlog;

pub use engine::{EngineError, EngineResult, PksEngine};
pub use field_index::{FieldIndexManager, FieldPostingIndex};
pub use region::{
    FieldRange, FieldZoneMap, RegionManager, RegionMeta, RegionState, pack_record_ptr,
    unpack_record_ptr,
};
pub use vlog::{SEPARATION_THRESHOLD, VLogManager, VLogRef};

#[cfg(test)]
mod bitcask_scan_boundary_tests;

