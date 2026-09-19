//! pks-bitcask — PKS-DB L0 热区行缓冲引擎（Plan34 S3-c 批2B 自 root `src/storage` 迁出）
//!
//! 组成：bitcask 引擎（engine/format/index/journal/region/vlog/field_index）+
//! bitcask_backend（`StorageBackend` 实现，L0 行缓冲）+ camal_tuner 自适应调参 +
//! region 分区管理 + gc_worker 后台回收 + secure_record 静态加密 + storage_strategy
//! 档位 + value_compress/crdt/crdt_merge/bloom/core(StorageCore) 随行件。
//!
//! 契约类型（CompactValue/Row/StorageBackend/binary_codec/backend_utils）在
//! [`pks_common`]；root `src/storage/mod.rs` 保留转发层使全库
//! `crate::storage::bitcask::X` 等路径零改动。

pub mod bloom;
pub mod bitcask;
pub mod bitcask_backend;
pub mod camal_tuner;
pub mod core;
/// 国密加密守卫（SM2/SM3/SM9 全链路）——与根包历史语义同款 crypto-gm 门控
#[cfg(feature = "crypto-gm")]
pub mod crypto_guard;
pub mod crdt;
pub mod crdt_merge;
pub mod gc_worker;
pub mod region;
pub mod secure_record;
pub mod storage_strategy;
pub mod value_compress;

#[cfg(test)]
mod bloom_more_tests;

// plan51 §5.2 SchemaCache release 基准（--ignored 手动跑）
#[cfg(test)]
mod schema_cache_bench_tests;
