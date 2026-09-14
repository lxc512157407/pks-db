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
#[cfg(test)]
mod core_cpu_tests;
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

// ── 断链测试接回（CR-2026-09-06-OrphanResurrection）──

#[cfg(test)]
#[path = "bitcask_concurrent_safety_tests.rs"]
mod bitcask_concurrent_safety_tests;
#[cfg(test)]
#[path = "bitcask_core_tests.rs"]
mod bitcask_core_tests;
#[cfg(test)]
#[path = "bitcask_engine_insert_tests.rs"]
mod bitcask_engine_insert_tests;
#[cfg(test)]
#[path = "bitcask_format_encode_tests.rs"]
mod bitcask_format_encode_tests;
#[cfg(test)]
#[path = "bitcask_get_tests.rs"]
mod bitcask_get_tests;
#[cfg(test)]
#[path = "bitcask_hash_index_batch_tests.rs"]
mod bitcask_hash_index_batch_tests;
#[cfg(test)]
#[path = "bitcask_hash_index_boundary_tests.rs"]
mod bitcask_hash_index_boundary_tests;
#[cfg(test)]
#[path = "bitcask_insert_tests.rs"]
mod bitcask_insert_tests;
#[cfg(test)]
#[path = "bitcask_journal_core_tests.rs"]
mod bitcask_journal_core_tests;
#[cfg(test)]
#[path = "bitcask_journal_core_threshold_tests.rs"]
mod bitcask_journal_core_threshold_tests;
#[cfg(test)]
#[path = "bitcask_journal_reader_tests.rs"]
mod bitcask_journal_reader_tests;
#[cfg(test)]
#[path = "bitcask_scan_tests.rs"]
mod bitcask_scan_tests;
#[cfg(test)]
#[path = "bitcask_vlog_segment_tests.rs"]
mod bitcask_vlog_segment_tests;
#[cfg(test)]
#[path = "r18_bitcask_insert_bug_verification_tests.rs"]
mod r18_bitcask_insert_bug_verification_tests;
#[cfg(test)]
#[path = "round19_bitcask_boundary_tests.rs"]
mod round19_bitcask_boundary_tests;
#[cfg(test)]
#[path = "round1_bitcask_insert_tests.rs"]
mod round1_bitcask_insert_tests;
#[cfg(test)]
#[path = "round2_bitcask_boundary_tests.rs"]
mod round2_bitcask_boundary_tests;
#[cfg(test)]
#[path = "round35_bitcask_engine_boundary_tests.rs"]
mod round35_bitcask_engine_boundary_tests;
#[cfg(all(test, feature = "crypto-gm"))]
#[path = "secure_record_bitcask_boundary_tests.rs"]
mod secure_record_bitcask_boundary_tests;
