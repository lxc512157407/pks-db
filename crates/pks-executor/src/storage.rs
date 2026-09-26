//! `crate::storage` 别名模块（自 lib/mod.rs 内联块 1:1 下沉，路径零改动）。

// —— pks-storage 直转（常编）——
pub use pks_storage::adaptive_cache;
pub use pks_storage::observe::ChangeOp;
pub use pks_storage::observe::ChangeBus;
pub use pks_common::value::Row;
pub use pks_storage::aeris_filter;
pub use pks_storage::column_chunk_secure;
pub use pks_storage::columnar_store;
pub use pks_storage::compact;
pub use pks_storage::field_index;
pub use pks_storage::filter_optimizer;
pub use pks_storage::observe;
pub use pks_storage::observer;
pub use pks_storage::pax_backend;
pub use pks_storage::pax_compress;
pub use pks_storage::pax_double_buffer;
pub use pks_storage::pax_incremental;
pub use crate::planner;
pub use pks_storage::pax_parallel;
pub use pks_storage::persistence;
pub use pks_storage::pipeline_core;
pub use pks_storage::saga;
pub use pks_storage::sandbox;
pub use pks_storage::table;
pub use pks_storage::text_dedup;
pub use pks_storage::tiered_store;
pub use pks_storage::ttl;
pub use pks_storage::wal;
pub use pks_storage::zone_map;
pub use pks_storage::zset_view;
// —— pks-bitcask 直转 ——
pub use pks_bitcask::bitcask;
pub use pks_bitcask::bitcask_backend;
pub use pks_bitcask::bloom;
pub use pks_bitcask::camal_tuner;
pub use pks_bitcask::core;
pub use pks_bitcask::crdt;
pub use pks_bitcask::crdt_merge;
pub use pks_bitcask::gc_worker;
pub use pks_bitcask::region;
pub use pks_bitcask::secure_record;
pub use pks_bitcask::storage_strategy;
pub use pks_bitcask::value_compress;
// —— pks_common 转发（root storage 同构 shim）——
pub use pks_common::binary_codec;
pub use pks_common::io_util;
pub use pks_common::types::DistanceMetric;
pub mod pipeline {
    pub use pks_common::pipeline_types::*;
}
pub mod pipeline_condition {
    pub use pks_common::pipeline_types::*;
}
// —— pks_backend（StorageBackend/Row/CompactValue/utils/decimal）——
pub mod pks_backend {
    pub mod types {
        pub use pks_common::value::{CompactValue, Row, SmallStr};
    }
    pub use pks_common::storage_backend::*;
    pub use pks_common::value::{CompactValue, Row, SmallStr};
    pub mod utils {
        pub use pks_common::backend_utils::utils::*;
    }
    pub use pks_common::backend_utils::{serialize, timestamp};
    pub use pks_common::backend_utils::transaction;
    pub use pks_common::backend_utils::TimestampOracle;
    pub use pks_common::backend_utils::{Transaction, TransactionStatus};
    pub mod decimal {
        pub use pks_common::decimal::*;
    }
}
// —— feature crate 面（cfg 门与 root 对齐）——
#[cfg(feature = "ai-native")]
pub mod agent_memory {
    pub use pks_ai::agent_memory::*;
}
#[cfg(feature = "learned-index")]
pub mod alt_index {
    pub use pks_storage::alt_index::*;
}
#[cfg(feature = "approx-query")]
pub mod approx_query_cache {
    pub use pks_approx::approx_query_cache::*;
}
#[cfg(feature = "approx-query")]
pub mod approximate_query {
    pub use pks_approx::approximate_query::*;
}
// auto_embed 类型面常编（config 层 EmbedGlobalConfig 依赖；getter 无 ai-native 专属逻辑）
pub mod auto_embed {
    pub use pks_graph::storage::auto_embed::*;
}
#[cfg(feature = "fulltext")]
pub mod bm25 {
    pub use pks_fulltext::bm25::*;
}
#[cfg(feature = "crypto-gm")]
pub mod crypto_guard {
    pub use pks_bitcask::crypto_guard::*;
}
#[cfg(feature = "vector-search")]
pub mod diskann {
    pub use pks_vector::diskann::*;
}
#[cfg(feature = "vector-search")]
pub mod hnsw_persist {
    pub use pks_vector::hnsw_persist::*;
}
#[cfg(feature = "graph")]
pub mod graph_rag {
    pub use pks_graph::storage::graph_rag::*;
}
#[cfg(feature = "graph")]
pub mod graph_store {
    pub use pks_graph::storage::graph_store::*;
}
#[cfg(feature = "graph")]
pub mod graph_stream {
    pub use pks_graph::storage::graph_stream::*;
}
#[cfg(feature = "graph")]
pub mod kg_reasoner {
    pub use pks_graph::storage::kg_reasoner::*;
}
#[cfg(feature = "learned-index")]
pub mod learned_index {
    pub use pks_learned_index::learned_index::*;
}
#[cfg(feature = "learned-index")]
pub mod learned_index_pla {
    pub use pks_learned_index::learned_index_pla;
}
#[cfg(feature = "mat-view")]
pub mod materialized_view {
    pub use pks_matview::materialized_view::*;
}
#[cfg(feature = "mat-view")]
pub mod materialized_view_helpers {
    // 路径兼容锚点（当前库内无消费者，迁移期保留）
    #[allow(unused_imports)]
    pub use pks_matview::materialized_view_helpers::*;
}
#[cfg(feature = "spatial")]
pub mod rtree {
    pub use pks_spatial::rtree::*;
}
#[cfg(feature = "fulltext")]
pub mod tokenizer {
    pub use pks_fulltext::tokenizer::*;
}
#[cfg(feature = "vector-search")]
pub mod vector {
    pub use pks_vector::vector::*;
}
#[cfg(feature = "vector-search")]
pub mod quotient_filter {
    pub use pks_vector::quotient_filter::*;
}
// —— 本 crate 随迁域（root 实码随 executor 迁入）——
pub mod secondary_index {
    pub use crate::secondary_index::*;
}
// —— gpu（root 门面 → pks_gpu；2026-09-05 pks-gpu 改 optional，gpu feature 关闭时不导出）
#[cfg(feature = "gpu")]
pub mod gpu {
    pub use pks_gpu::gpu::*;
}
