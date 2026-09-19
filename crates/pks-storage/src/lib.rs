//! PKS-DB 存储域 crate（Plan34 S3-c）
//!
//! PAX 列存核心（pax_backend/tiered_store/columnar_store 等）与存储域
//! 散装组件（wal/saga/filter_optimizer 等）的归宿。分批迁入：
//! - 批3（本批）：骨架 + 叶子层（散装叶子 + table + columnar_store 基座）
//! - 批4：中层（wal/saga/pipeline_core/pax_compress/pax_incremental/
//!   field_index/alt_index）
//! - 批5：顶层组装（pax_backend + tiered_store + filter_optimizer）
//!
//! root `src/storage/mod.rs` 保留 `pub use pks_storage::x;` 转发，
//! 全库 `crate::x` 旧路径零改动。

pub mod alt_index;
#[cfg(test)]
mod alt_index_cache_tests;
#[cfg(test)]
mod aeris_filter_tests;
pub mod field_index;
pub mod pax_compress;
pub mod pax_incremental;
pub mod pipeline_core;
pub mod saga;
pub mod wal;
pub mod filter_optimizer;
pub mod pax_backend;
pub mod tiered_store;
pub mod adaptive_cache;
pub mod aeris_filter;
pub mod column_chunk_secure;
#[cfg(test)]
mod column_chunk_secure_tests;
#[cfg(test)]
mod codec_and_stream_tests;
#[cfg(test)]
mod misc_low_coverage_tests;
pub mod columnar_store;
/// 兼容 shim：compact 引擎级测试已迁移至 tests/compact_engine_tests.rs
/// （原文件引用根 crate PksEngine，无法在 pks-storage lib 内编译——2026-08-28 归位）。
/// 保留空模块仅为不断链 pks-executor / 根 crate 的 re-export。
pub mod compact {}
pub mod observe;
#[cfg(test)]
mod observer_tests;
#[cfg(test)]
mod observe_pubsub_tests;
pub mod observer;
pub mod pax_double_buffer;
pub mod pax_parallel;
#[cfg(test)]
mod pax_parallel_tests;
#[cfg(test)]
mod pax_core_and_handle_tests;
#[cfg(test)]
mod tiered_config_tests;
#[cfg(test)]
mod table_and_tiered_stats_tests;
/// 兼容 shim：persistence 引擎级测试已迁移至 tests/persistence_engine_tests.rs（同上）。
pub mod persistence {}
pub mod sandbox;
pub mod table;
pub mod text_dedup;
pub mod ttl;
pub mod zone_map;
#[cfg(test)]
mod zone_map_pruning_tests;
pub mod zset_view;
#[cfg(test)]
mod zset_view_tests;

/// `ObserverSystem` 实现 pks-approx 的 `TableChangeNotifier` 窄 trait
/// （plan34 S3-d 孤儿规则落位：trait 在 pks-approx、类型在根包，impl 必须在
/// 根包。`&Arc<ObserverSystem>` 不能 blanket impl——Arc 覆盖本地类型，E0117；
/// 调用点统一 `arc.as_ref()` 传 `&ObserverSystem`）。
#[cfg(feature = "approx-query")]
mod approx_notifier_impl {
    use pks_approx::approx_query_cache::TableChangeNotifier;
    use crate::observer::ObserverSystem;
    use pks_common::change_event::ChangeEvent;

    impl TableChangeNotifier for ObserverSystem {
        fn register_change_observer(
            &self,
            table: &str,
            callback: Box<dyn Fn(&ChangeEvent) + Send + Sync>,
        ) -> u64 {
            self.register_observer(table, move |event| callback(event))
        }

        fn unregister_change_observer(&self, observer_id: u64) -> bool {
            self.unregister_observer(observer_id)
        }
    }
}

// plan51 P1 直灌 release 基准（--ignored 手动跑）
#[cfg(test)]
mod p1_insert_bench_tests;
