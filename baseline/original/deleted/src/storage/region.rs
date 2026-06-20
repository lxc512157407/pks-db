/// Region partition manager for PKS-DB v0.5.
///
/// Design principles:
/// - Region = logical partition of a namespace's journal
/// - Active Region: mutable, accepts writes
/// - Sealed Region: immutable, optimized (Zone Map + Field Index + Dead Map)
/// - Stripe = sub-unit within a Region for Zone Map granularity
/// - Seal-time optimization: index construction happens at seal, not during writes
///
/// Performance characteristics:
/// - Write path: O(1) append, same as emdb (zero overhead)
/// - Seal: O(Region_size) one-time scan
/// - Query: Zone Map pruning (skip 60-90% stripes) + Field Index (bitmap intersection)
/// - GC: Stripe-level granularity, only rewrite high-dead-rate stripes
use crate::storage::bloom::FieldBloomFilters;
use crate::storage::storage_strategy::global_config;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

// ========================================================================
// Constants
// ========================================================================

/// Default max records per Region before triggering seal.
pub const DEFAULT_REGION_CAPACITY: u32 = 65_536;

/// Default records per Stripe (Zone Map granularity).
pub const DEFAULT_STRIPE_SIZE: u32 = 64;

/// Dead ratio threshold above which a Stripe/Region needs GC.
pub const GC_DEAD_RATIO_THRESHOLD: f64 = 0.5;

// ========================================================================
// Region State Machine
// ========================================================================

/// Lifecycle states of a Region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegionState {
    /// Actively accepting writes.
    Active,
    /// Journal closed for writes; background optimizer building indexes.
    Sealing,
    /// Fully sealed: immutable, indexes built, ready for optimized queries.
    Sealed,
}

// ========================================================================
// Stripe Statistics (built at seal time)
// ========================================================================

/// Statistics for one Stripe within a sealed Region.
/// Used for Zone Map pruning: if query condition falls outside [min, max], skip this Stripe.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StripeStats {
    /// Stripe index within the Region.
    pub stripe_id: u32,
    /// Number of records in this stripe.
    pub record_count: u32,
    /// Per-field min value (only for zone_map: true fields).
    pub field_min: HashMap<String, serde_json::Value>,
    /// Per-field max value (only for zone_map: true fields).
    pub field_max: HashMap<String, serde_json::Value>,
    /// Per-field null count.
    pub field_null_count: HashMap<String, u32>,
}

// ========================================================================
// Region Metadata
// ========================================================================

/// Metadata for a single Region.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegionMeta {
    /// Region ID (monotonically increasing within a namespace).
    pub region_id: u32,
    /// Current state.
    pub state: RegionState,
    /// Number of records written to this Region.
    pub record_count: u32,
    /// Capacity limit (triggers seal when reached).
    pub capacity: u32,
    /// Stripe size (records per Stripe for Zone Map).
    pub stripe_size: u32,
    /// Stripe statistics (built at seal time, empty for Active regions).
    pub stripe_stats: Vec<StripeStats>,
    /// Number of dead (overwritten/deleted) records.
    pub dead_count: u32,
    /// Average value size (bytes). Used to decide KV separation at seal time.
    pub avg_value_size: u64,
    /// Total bytes written.
    pub total_bytes: u64,
    /// Per-field Bloom Filters (built at seal time, v0.4).
    #[serde(default)]
    pub bloom_filters: FieldBloomFilters,
}

impl RegionMeta {
    pub fn new(region_id: u32) -> Self {
        Self::with_capacity(region_id, DEFAULT_REGION_CAPACITY, DEFAULT_STRIPE_SIZE)
    }

    pub fn with_capacity(region_id: u32, capacity: u32, stripe_size: u32) -> Self {
        Self {
            region_id,
            state: RegionState::Active,
            record_count: 0,
            capacity,
            stripe_size,
            stripe_stats: Vec::new(),
            dead_count: 0,
            avg_value_size: 0,
            total_bytes: 0,
            bloom_filters: FieldBloomFilters::default(),
        }
    }

    /// Check if this Region should be sealed.
    pub fn should_seal(&self) -> bool {
        self.state == RegionState::Active && self.record_count >= self.capacity
    }

    /// Dead ratio for GC decisions.
    pub fn dead_ratio(&self) -> f64 {
        if self.record_count == 0 {
            return 0.0;
        }
        self.dead_count as f64 / self.record_count as f64
    }

    /// Whether this Region needs GC (Stripe-level or full rewrite).
    pub fn needs_gc(&self) -> bool {
        self.state == RegionState::Sealed && self.dead_ratio() > GC_DEAD_RATIO_THRESHOLD
    }

    /// Record a write to this Region. Returns true if seal should be triggered.
    pub fn record_write(&mut self, value_size: u64) -> bool {
        self.record_count += 1;
        self.total_bytes += value_size;
        self.avg_value_size = self.total_bytes / self.record_count as u64;
        self.should_seal()
    }

    /// Record a dead entry (key overwritten in a newer Region).
    pub fn record_dead(&mut self) {
        self.dead_count += 1;
    }

    /// Get the Stripe ID for a given record index.
    pub fn stripe_for_record(&self, record_idx: u32) -> u32 {
        record_idx / self.stripe_size
    }
}

// ========================================================================
// Region Manager (per namespace)
// ========================================================================

/// Manages all Regions for a single namespace (table).
///
/// Thread safety: uses atomic counters for hot path (record_count, current_region),
/// RwLock for region list mutations.
pub struct RegionManager {
    /// All regions, indexed by region_id.
    regions: parking_lot::RwLock<HashMap<u32, RegionMeta>>,
    /// ID of the currently active Region.
    active_region_id: AtomicU32,
    /// Next region ID to allocate.
    next_region_id: AtomicU32,
    /// Capacity per Region.
    region_capacity: u32,
    /// Records per Stripe.
    stripe_size: u32,
    /// Total records across all regions.
    total_records: AtomicU64,
}

impl RegionManager {
    /// Create a new RegionManager with auto-detected device settings.
    pub fn new() -> Self {
        let config = global_config();
        Self::with_config(config.region_capacity, config.stripe_size)
    }

    pub fn with_config(region_capacity: u32, stripe_size: u32) -> Self {
        let initial_id = 0u32;
        let mut regions = HashMap::new();
        regions.insert(initial_id, RegionMeta::with_capacity(initial_id, region_capacity, stripe_size));

        Self {
            regions: parking_lot::RwLock::new(regions),
            active_region_id: AtomicU32::new(initial_id),
            next_region_id: AtomicU32::new(1),
            region_capacity,
            stripe_size,
            total_records: AtomicU64::new(0),
        }
    }

    /// Get the active Region ID (for write routing).
    pub fn active_region_id(&self) -> u32 {
        self.active_region_id.load(Ordering::Relaxed)
    }

    /// Record a write to the active Region. Returns (active_region_id, should_seal).
    /// If should_seal is true, caller should trigger seal + new region allocation.
    pub fn record_write(&self, value_size: u64) -> (u32, bool) {
        let region_id = self.active_region_id.load(Ordering::Relaxed);
        self.total_records.fetch_add(1, Ordering::Relaxed);

        let mut regions = self.regions.write();
        if let Some(region) = regions.get_mut(&region_id) {
            let should_seal = region.record_write(value_size);
            (region_id, should_seal)
        } else {
            (region_id, false)
        }
    }

    /// Seal the current active Region and create a new one.
    /// Returns the new active Region ID.
    pub fn seal_and_rotate(&self) -> u32 {
        let old_id = self.active_region_id.load(Ordering::Relaxed);
        let new_id = self.next_region_id.fetch_add(1, Ordering::Relaxed);

        {
            let mut regions = self.regions.write();
            // Close old region
            if let Some(region) = regions.get_mut(&old_id) {
                region.state = RegionState::Sealing;
            }
            // Create new active region
            regions.insert(new_id, RegionMeta::with_capacity(new_id, self.region_capacity, self.stripe_size));
        }

        self.active_region_id.store(new_id, Ordering::Relaxed);
        new_id
    }

    /// Complete sealing: mark a region as fully sealed with built statistics.
    pub fn complete_seal(&self, region_id: u32, stripe_stats: Vec<StripeStats>) {
        let mut regions = self.regions.write();
        if let Some(region) = regions.get_mut(&region_id) {
            region.state = RegionState::Sealed;
            region.stripe_stats = stripe_stats;
        }
    }

    /// Set Bloom Filters for a sealed region (built from record scan).
    pub fn set_bloom_filters(&self, region_id: u32, bloom_filters: FieldBloomFilters) {
        let mut regions = self.regions.write();
        if let Some(region) = regions.get_mut(&region_id) {
            region.bloom_filters = bloom_filters;
        }
    }

    /// Record a dead entry in a specific region.
    pub fn record_dead(&self, region_id: u32) {
        let regions = self.regions.read();
        if let Some(_region) = regions.get(&region_id) {
            // We need write access, but RwLock is already read-locked.
            // Use a separate approach: drop read lock, acquire write lock.
            drop(regions);
            let mut regions = self.regions.write();
            if let Some(region) = regions.get_mut(&region_id) {
                region.record_dead();
            }
        }
    }

    /// Get metadata for a specific region (for query planning).
    pub fn get_region(&self, region_id: u32) -> Option<RegionMeta> {
        let regions = self.regions.read();
        regions.get(&region_id).cloned()
    }

    /// Get all sealed regions (for query planning with Zone Map pruning).
    pub fn sealed_regions(&self) -> Vec<RegionMeta> {
        let regions = self.regions.read();
        regions
            .values()
            .filter(|r| r.state == RegionState::Sealed)
            .cloned()
            .collect()
    }

    /// Get the active region metadata.
    pub fn active_region(&self) -> Option<RegionMeta> {
        let active_id = self.active_region_id.load(Ordering::Relaxed);
        self.get_region(active_id)
    }

    /// Find regions that need GC.
    pub fn regions_needing_gc(&self) -> Vec<u32> {
        let regions = self.regions.read();
        regions
            .values()
            .filter(|r| r.needs_gc())
            .map(|r| r.region_id)
            .collect()
    }

    /// Total number of regions.
    pub fn region_count(&self) -> usize {
        let regions = self.regions.read();
        regions.len()
    }

    /// Total records across all regions.
    pub fn total_record_count(&self) -> u64 {
        self.total_records.load(Ordering::Relaxed)
    }

    /// Prune sealed regions using Zone Map for a given field condition.
    /// Returns region IDs that might contain matching records.
    pub fn prune_by_zone_map(
        &self,
        field: &str,
        condition: &ZoneMapCondition,
    ) -> Vec<u32> {
        let regions = self.regions.read();
        let mut result = Vec::new();

        for region in regions.values() {
            match region.state {
                RegionState::Active => {
                    // Active region: always include (no Zone Map available)
                    result.push(region.region_id);
                }
                RegionState::Sealed => {
                    // Check each stripe: if any stripe might match, include this region
                    if self.region_might_match(region, field, condition) {
                        result.push(region.region_id);
                    }
                }
                RegionState::Sealing => {
                    // Sealing in progress: include to be safe
                    result.push(region.region_id);
                }
            }
        }
        result
    }

    /// Check if any Stripe in a sealed Region might match the condition.
    fn region_might_match(
        &self,
        region: &RegionMeta,
        field: &str,
        condition: &ZoneMapCondition,
    ) -> bool {
        for stripe in &region.stripe_stats {
            let min = stripe.field_min.get(field);
            let max = stripe.field_max.get(field);

            match (min, max) {
                (Some(min_val), Some(max_val)) => {
                    if condition.might_match(min_val, max_val) {
                        return true;
                    }
                }
                _ => return true, // No stats for this field: can't prune
            }
        }
        false
    }

    /// Prune regions using Bloom Filters for equality conditions.
    /// Returns region IDs that might contain the given field=value.
    /// Active/Sealing regions are always included.
    pub fn bloom_prune_regions(&self, field: &str, value: &str) -> Vec<u32> {
        let regions = self.regions.read();
        let mut result = Vec::new();

        for region in regions.values() {
            match region.state {
                RegionState::Active | RegionState::Sealing => {
                    // Active/Sealing: always include
                    result.push(region.region_id);
                }
                RegionState::Sealed => {
                    // Check Bloom Filter: if might_contain 鈫?include
                    if region.bloom_filters.might_contain(field, value) {
                        result.push(region.region_id);
                    }
                }
            }
        }
        result
    }
}

// ========================================================================
// Zone Map Condition (for query pruning)
// ========================================================================

/// A query condition used for Zone Map pruning.
#[derive(Debug, Clone)]
pub enum ZoneMapCondition {
    /// field > value
    Gt(serde_json::Value),
    /// field >= value
    Gte(serde_json::Value),
    /// field < value
    Lt(serde_json::Value),
    /// field <= value
    Lte(serde_json::Value),
    /// field between low and high (inclusive)
    Between(serde_json::Value, serde_json::Value),
    /// field = value (exact match)
    Eq(serde_json::Value),
}

impl ZoneMapCondition {
    /// Check if this condition might match any record in a Stripe with [min, max].
    /// Returns true if we can't definitively rule out a match.
    pub fn might_match(&self, min: &serde_json::Value, max: &serde_json::Value) -> bool {
        match self {
            ZoneMapCondition::Gt(v) => compare_values(max, v) == std::cmp::Ordering::Greater,
            ZoneMapCondition::Gte(v) => compare_values(max, v) != std::cmp::Ordering::Less,
            ZoneMapCondition::Lt(v) => compare_values(min, v) == std::cmp::Ordering::Less,
            ZoneMapCondition::Lte(v) => compare_values(min, v) != std::cmp::Ordering::Greater,
            ZoneMapCondition::Between(lo, hi) => {
                // min <= hi AND max >= lo
                compare_values(min, hi) != std::cmp::Ordering::Greater
                    && compare_values(max, lo) != std::cmp::Ordering::Less
            }
            ZoneMapCondition::Eq(v) => {
                // min <= v <= max
                compare_values(min, v) != std::cmp::Ordering::Greater
                    && compare_values(max, v) != std::cmp::Ordering::Less
            }
        }
    }
}

/// Compare two JSON values for Zone Map purposes.
/// Supports I64 and F64 comparison. Returns Less/Equal/Greater or Less for incomparable types.
fn compare_values(a: &serde_json::Value, b: &serde_json::Value) -> std::cmp::Ordering {
    use serde_json::Value;
    match (a, b) {
        (Value::Number(an), Value::Number(bn)) => {
            let af = an.as_f64().unwrap_or(0.0);
            let bf = bn.as_f64().unwrap_or(0.0);
            af.partial_cmp(&bf).unwrap_or(std::cmp::Ordering::Equal)
        }
        (Value::String(as_), Value::String(bs)) => as_.cmp(bs),
        _ => std::cmp::Ordering::Equal, // Incomparable: can't prune
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_region_meta_basic() {
        let meta = RegionMeta::new(0);
        assert_eq!(meta.state, RegionState::Active);
        assert_eq!(meta.record_count, 0);
        assert!(!meta.should_seal());
    }

    #[test]
    fn test_region_seal_trigger() {
        let mut meta = RegionMeta::with_capacity(0, 3, 64);
        assert!(!meta.record_write(100));
        assert!(!meta.record_write(200));
        assert!(meta.record_write(300)); // 3rd write triggers seal
        assert_eq!(meta.record_count, 3);
        assert_eq!(meta.avg_value_size, 200); // (100+200+300)/3
    }

    #[test]
    fn test_region_dead_ratio() {
        let mut meta = RegionMeta::new(0);
        assert_eq!(meta.dead_ratio(), 0.0);
        meta.record_count = 10;
        meta.dead_count = 3;
        assert!((meta.dead_ratio() - 0.3).abs() < 0.01);
        assert!(!meta.needs_gc()); // 30% < 50%, AND state is Active (not Sealed)
        meta.state = RegionState::Sealed; // Only sealed regions can need GC
        meta.dead_count = 6;
        assert!(meta.needs_gc()); // 60% > 50%, AND state is Sealed
    }

    #[test]
    fn test_region_manager_seal_rotate() {
        let mgr = RegionManager::with_config(2, 64);
        assert_eq!(mgr.active_region_id(), 0);

        let (_, seal1) = mgr.record_write(50);
        assert!(!seal1);
        let (_, seal2) = mgr.record_write(100);
        assert!(seal2); // 2nd write triggers seal

        let new_id = mgr.seal_and_rotate();
        assert_eq!(new_id, 1);
        assert_eq!(mgr.active_region_id(), 1);

        // Old region should be in Sealing state
        let old = mgr.get_region(0).unwrap();
        assert_eq!(old.state, RegionState::Sealing);
    }

    #[test]
    fn test_region_manager_complete_seal() {
        let mgr = RegionManager::with_config(1, 2);

        mgr.record_write(50);
        mgr.seal_and_rotate();

        // Complete seal with stripe stats
        let stats = vec![
            StripeStats {
                stripe_id: 0,
                record_count: 1,
                field_min: HashMap::from([("age".into(), serde_json::json!(25))]),
                field_max: HashMap::from([("age".into(), serde_json::json!(25))]),
                field_null_count: HashMap::new(),
            },
        ];
        mgr.complete_seal(0, stats);

        let region = mgr.get_region(0).unwrap();
        assert_eq!(region.state, RegionState::Sealed);
        assert_eq!(region.stripe_stats.len(), 1);
    }

    #[test]
    fn test_zone_map_pruning() {
        let mgr = RegionManager::with_config(100, 64);

        // Seal region 0 with age [20, 40]
        let stats = vec![
            StripeStats {
                stripe_id: 0,
                record_count: 10,
                field_min: HashMap::from([("age".into(), serde_json::json!(20))]),
                field_max: HashMap::from([("age".into(), serde_json::json!(40))]),
                field_null_count: HashMap::new(),
            },
        ];

        // Manually set up: seal region 0
        mgr.seal_and_rotate(); // creates region 1, region 0 鈫?Sealing
        mgr.complete_seal(0, stats);

        // Query age > 50: region 0 max is 40 鈫?should be pruned
        let matching = mgr.prune_by_zone_map("age", &ZoneMapCondition::Gt(serde_json::json!(50)));
        assert_eq!(matching, vec![1]); // only active region 1

        // Query age > 30: region 0 max is 40 鈫?might match
        let matching = mgr.prune_by_zone_map("age", &ZoneMapCondition::Gt(serde_json::json!(30)));
        assert!(matching.contains(&0)); // sealed region 0 included
        assert!(matching.contains(&1)); // active region 1 always included
    }

    #[test]
    fn test_zone_map_condition_eq() {
        let cond = ZoneMapCondition::Eq(serde_json::json!(30));
        assert!(cond.might_match(&serde_json::json!(20), &serde_json::json!(40))); // 20 <= 30 <= 40
        assert!(!cond.might_match(&serde_json::json!(31), &serde_json::json!(40))); // 31 > 30
        assert!(!cond.might_match(&serde_json::json!(10), &serde_json::json!(29))); // 29 < 30
    }

    #[test]
    fn test_zone_map_condition_between() {
        let cond = ZoneMapCondition::Between(serde_json::json!(25), serde_json::json!(35));
        assert!(cond.might_match(&serde_json::json!(20), &serde_json::json!(40))); // overlap
        assert!(cond.might_match(&serde_json::json!(30), &serde_json::json!(50))); // overlap
        assert!(!cond.might_match(&serde_json::json!(40), &serde_json::json!(50))); // no overlap
    }

    #[test]
    fn test_stripe_for_record() {
        let meta = RegionMeta::with_capacity(0, 10000, 64);
        assert_eq!(meta.stripe_for_record(0), 0);
        assert_eq!(meta.stripe_for_record(63), 0);
        assert_eq!(meta.stripe_for_record(64), 1);
        assert_eq!(meta.stripe_for_record(128), 2);
    }

    #[test]
    fn test_total_record_count() {
        let mgr = RegionManager::with_config(1000, 64);
        mgr.record_write(50);
        mgr.record_write(100);
        mgr.record_write(150);
        assert_eq!(mgr.total_record_count(), 3);
    }

    // 鈹€鈹€ Bloom Filter 闆嗘垚娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_bloom_filter_in_region_meta_default() {
        let meta = RegionMeta::new(0);
        // 榛樿 bloom_filters 涓虹┖
        assert!(meta.bloom_filters.fields().is_empty());
    }

    #[test]
    fn test_set_bloom_filters() {
        use crate::storage::bloom::FieldBloomFilters;

        let mgr = RegionManager::with_config(1, 64);
        mgr.record_write(50);
        mgr.seal_and_rotate();
        mgr.complete_seal(0, vec![]);

        // 璁剧疆 Bloom Filters
        let mut bf = FieldBloomFilters::new();
        bf.insert("status", "active", 100);
        bf.insert("status", "inactive", 100);
        bf.insert("category", "electronics", 100);
        mgr.set_bloom_filters(0, bf);

        // 楠岃瘉宸茶缃?        let region = mgr.get_region(0).unwrap();
        assert!(region.bloom_filters.might_contain("status", "active"));
        assert!(region.bloom_filters.might_contain("status", "inactive"));
        assert!(!region.bloom_filters.might_contain("status", "banned"));
    }

    #[test]
    fn test_bloom_prune_regions_basic() {
        use crate::storage::bloom::FieldBloomFilters;

        let mgr = RegionManager::with_config(10, 64);

        // region 0: 鍐欐弧鍚庡皝鍗?        for _ in 0..10 {
            mgr.record_write(50);
        }
        // record_write 鍦ㄧ 10 娆¤繑鍥?should_seal=true
        let new_id = mgr.seal_and_rotate(); // region 0 鈫?Sealing, region 1 鈫?Active
        assert_eq!(new_id, 1);

        let stats = vec![StripeStats {
            stripe_id: 0,
            record_count: 10,
            field_min: HashMap::from([("age".into(), serde_json::json!(20))]),
            field_max: HashMap::from([("age".into(), serde_json::json!(40))]),
            field_null_count: HashMap::new(),
        }];
        mgr.complete_seal(0, stats);

        // 璁剧疆 Bloom Filter: region 0 鍖呭惈 status=active 鍜?status=inactive
        let mut bf = FieldBloomFilters::new();
        bf.insert("status", "active", 100);
        bf.insert("status", "inactive", 100);
        mgr.set_bloom_filters(0, bf);

        // bloom_prune: status=active 鈫?region 0 (bloom says maybe) + region 1 (active)
        let result = mgr.bloom_prune_regions("status", "active");
        assert!(result.contains(&0));
        assert!(result.contains(&1));

        // bloom_prune: status=banned 鈫?region 0 琚鍓紙bloom says no锛夛紝region 1 淇濈暀
        let result = mgr.bloom_prune_regions("status", "banned");
        assert!(!result.contains(&0));
        assert!(result.contains(&1));
    }

    #[test]
    fn test_bloom_prune_no_bloom_data() {
        let mgr = RegionManager::with_config(10, 64);
        for _ in 0..10 {
            mgr.record_write(50);
        }
        mgr.seal_and_rotate();
        mgr.complete_seal(0, vec![]);
        // 鏈缃?bloom_filters 鈫?淇濆畧杩斿洖 true锛堝寘鍚墍鏈?region锛?
        let result = mgr.bloom_prune_regions("status", "active");
        assert!(result.contains(&0)); // 鏃?bloom 鈫?淇濆畧鍖呭惈
        assert!(result.contains(&1)); // active region
    }

    #[test]
    fn test_bloom_prune_combined_with_zone_map() {
        use crate::storage::bloom::FieldBloomFilters;

        let mgr = RegionManager::with_config(10, 64);
        for _ in 0..10 {
            mgr.record_write(50);
        }
        let new_id = mgr.seal_and_rotate();
        assert_eq!(new_id, 1);

        let stats = vec![StripeStats {
            stripe_id: 0,
            record_count: 10,
            field_min: HashMap::from([("age".into(), serde_json::json!(20))]),
            field_max: HashMap::from([("age".into(), serde_json::json!(40))]),
            field_null_count: HashMap::new(),
        }];
        mgr.complete_seal(0, stats);

        // Bloom Filter: region 0 鍖呭惈 status=active
        let mut bf = FieldBloomFilters::new();
        bf.insert("status", "active", 100);
        mgr.set_bloom_filters(0, bf);

        // Zone Map: age > 50 鈫?region 0 琚鍓紙max=40 < 50锛?        let zm_result = mgr.prune_by_zone_map("age", &ZoneMapCondition::Gt(serde_json::json!(50)));
        assert!(!zm_result.contains(&0));
        assert!(zm_result.contains(&1));

        // Bloom: status=active 鈫?region 0 淇濈暀锛坆loom says maybe锛?        let bloom_result = mgr.bloom_prune_regions("status", "active");
        assert!(bloom_result.contains(&0));
        assert!(bloom_result.contains(&1));

        // Bloom: status=banned 鈫?region 0 琚鍓?        let bloom_result = mgr.bloom_prune_regions("status", "banned");
        assert!(!bloom_result.contains(&0));
        assert!(bloom_result.contains(&1));
    }

    #[test]
    fn test_bloom_filter_serde_roundtrip() {
        use crate::storage::bloom::FieldBloomFilters;

        let mgr = RegionManager::with_config(1, 64);
        mgr.record_write(50);
        mgr.seal_and_rotate();
        mgr.complete_seal(0, vec![]);

        let mut bf = FieldBloomFilters::new();
        bf.insert("name", "alice", 50);
        bf.insert("name", "bob", 50);
        mgr.set_bloom_filters(0, bf);

        // 搴忓垪鍖?鈫?鍙嶅簭鍒楀寲
        let region = mgr.get_region(0).unwrap();
        let json = serde_json::to_string(&region).unwrap();
        let restored: RegionMeta = serde_json::from_str(&json).unwrap();

        assert!(restored.bloom_filters.might_contain("name", "alice"));
        assert!(restored.bloom_filters.might_contain("name", "bob"));
        assert!(!restored.bloom_filters.might_contain("name", "charlie"));
    }
}
