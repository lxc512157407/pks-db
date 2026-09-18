use crate::storage::field_index::Bitmap;
use serde::{Deserialize, Serialize};

/// A compiled query plan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryPlan {
    /// The primary table for this query.
    pub primary_table: String,
    /// Tables involved (including JOIN targets).
    pub involved_tables: Vec<String>,
    /// JOIN hops: ordered list of (from_table, to_table, join_key, target_key).
    pub join_hops: Vec<JoinStep>,
    /// Whether this is a Fast Path (single-table, equality filters only).
    pub fast_path: bool,
    /// Region IDs to scan (after Zone Map pruning).
    pub candidate_regions: Vec<u32>,
    /// Fields that can use Field Index (indexed fields in filters).
    pub indexed_filter_fields: Vec<String>,
    /// Cache fingerprint for this plan.
    pub fingerprint: String,
}

/// One JOIN step in a query plan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinStep {
    pub from_table: String,
    pub to_table: String,
    pub source_key: String,
    pub target_key: String,
}

/// Result of plan execution against Field Index.
#[derive(Debug, Clone)]
pub struct IndexLookupResult {
    /// Bitmap of matching record indices.
    pub bitmap: Bitmap,
    /// Number of records that passed the index filter.
    pub matched_count: u32,
}

// plan41.1 P0 批次C：QueryPlan/JoinStep serde 往返 + IndexLookupResult 组装
#[cfg(test)]
#[path = "types_cov_tests.rs"]
mod types_cov_tests;
