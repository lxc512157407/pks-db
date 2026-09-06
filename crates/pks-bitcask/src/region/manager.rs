use super::types::{
    DEFAULT_REGION_CAPACITY, DEFAULT_STRIPE_SIZE, RegionMeta, RegionState, StripeStats,
};
use super::zone_map::ZoneMapCondition;
use crate::bloom::FieldBloomFilters;
use crate::storage_strategy::global_config;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// 管理单个命名空间（表）的所有 Region。
///
/// 线程安全：热路径使用原子计数器（record_count, current_region），
/// Region 列表变更使用 RwLock，Zone Map 统计使用独立锁避免裁剪/更新占用 region 大锁。
pub struct RegionManager {
    /// 所有 region，以 region_id 为索引。
    regions: parking_lot::RwLock<HashMap<u32, RegionMeta>>,
    /// 已封印 Region 的 Zone Map 统计，独立于 region 元数据锁。
    zone_map_stats: parking_lot::RwLock<HashMap<u32, Vec<StripeStats>>>,
    /// 当前活跃 Region 的 ID。
    active_region_id: AtomicU32,
    /// 下一个要分配的 Region ID。
    next_region_id: AtomicU32,
    /// 每个 Region 的容量。
    region_capacity: u32,
    /// 每条 Stripe 的记录数。
    stripe_size: u32,
    /// 所有 region 的总记录数。
    total_records: AtomicU64,
}

impl Default for RegionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl RegionManager {
    /// 使用自动检测的设备设置创建 RegionManager。
    pub fn new() -> Self {
        let config = global_config();
        Self::with_config(config.region_capacity, config.stripe_size)
    }

    pub fn with_config(region_capacity: u32, stripe_size: u32) -> Self {
        let initial_id = 0u32;
        let mut regions = HashMap::new();
        regions.insert(
            initial_id,
            RegionMeta::with_capacity(initial_id, region_capacity, stripe_size),
        );

        Self {
            regions: parking_lot::RwLock::new(regions),
            zone_map_stats: parking_lot::RwLock::new(HashMap::new()),
            active_region_id: AtomicU32::new(initial_id),
            next_region_id: AtomicU32::new(1),
            region_capacity,
            stripe_size,
            total_records: AtomicU64::new(0),
        }
    }

    /// 从 bitcask::RegionMeta 列表构建只读快照（供 gc_worker / planner_core 使用）。
    ///
    /// 这是下一代架构的 Breaking Change 入口：将 bitcask 内部的 RegionMeta
    /// 转换为 `region::RegionMeta`，使 `region/` 模块的 ZoneMap/Bloom/GC
    /// 框架能直接消费生产数据，而不依赖 bitcask 具体类型。
    pub fn from_bitcask_metas(metas: Vec<crate::bitcask::region::RegionMeta>) -> Self {
        let mgr = Self::with_config(DEFAULT_REGION_CAPACITY, DEFAULT_STRIPE_SIZE);
        for meta in metas {
            let region_meta: RegionMeta = meta.into();
            let rid = region_meta.region_id;
            mgr.regions.write().insert(rid, region_meta.clone());
            if let Some(_stripe) = region_meta.stripe_stats.first() {
                mgr.zone_map_stats
                    .write()
                    .insert(rid, region_meta.stripe_stats);
            }
            // 更新 next_region_id 以避免 ID 冲突
            if rid >= mgr.next_region_id.load(Ordering::Relaxed) {
                mgr.next_region_id.store(rid + 1, Ordering::Relaxed);
            }
        }
        mgr
    }

    /// 获取活跃 Region ID（用于写入路由）。
    pub fn active_region_id(&self) -> u32 {
        self.active_region_id.load(Ordering::Relaxed)
    }

    /// 记录一次写入到活跃 Region。
    /// 返回 (active_region_id, should_seal)。
    /// 如果 should_seal 为 true，调用者应触发封印 + 新 Region 分配。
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

    /// 封印当前活跃 Region 并创建新 Region。
    /// 返回新的活跃 Region ID。
    pub fn seal_and_rotate(&self) -> u32 {
        let old_id = self.active_region_id.load(Ordering::Relaxed);
        let new_id = self.next_region_id.fetch_add(1, Ordering::Relaxed);

        {
            let mut regions = self.regions.write();
            if let Some(region) = regions.get_mut(&old_id) {
                region.state = RegionState::Sealing;
            }
            regions.insert(
                new_id,
                RegionMeta::with_capacity(new_id, self.region_capacity, self.stripe_size),
            );
        }

        self.active_region_id.store(new_id, Ordering::Relaxed);
        new_id
    }

    /// 完成封印：将 region 标记为完全封印并附带构建好的统计。
    pub fn complete_seal(&self, region_id: u32, stripe_stats: Vec<StripeStats>) {
        self.zone_map_stats
            .write()
            .insert(region_id, stripe_stats.clone());

        let mut regions = self.regions.write();
        if let Some(region) = regions.get_mut(&region_id) {
            region.state = RegionState::Sealed;
            region.stripe_stats = stripe_stats;
        }
    }

    /// 为已封印的 region 设置布隆过滤器（从记录扫描构建）。
    pub fn set_bloom_filters(&self, region_id: u32, bloom_filters: FieldBloomFilters) {
        let mut regions = self.regions.write();
        if let Some(region) = regions.get_mut(&region_id) {
            region.bloom_filters = bloom_filters;
        }
    }

    /// 在指定 Region 中记录一个死亡条目。
    ///
    /// H103 修复：直接获取写锁，消除 read→drop→write 竞态窗口。
    pub fn record_dead(&self, region_id: u32) {
        let mut regions = self.regions.write();
        if let Some(region) = regions.get_mut(&region_id) {
            region.record_dead();
        }
    }

    /// 获取指定 Region 的元数据（用于查询规划）。
    pub fn get_region(&self, region_id: u32) -> Option<RegionMeta> {
        let mut region = {
            let regions = self.regions.read();
            regions.get(&region_id).cloned()
        }?;
        if let Some(stats) = self.zone_map_stats.read().get(&region_id) {
            region.stripe_stats = stats.clone();
        }
        Some(region)
    }

    /// 获取所有已封印的 Region（用于 Zone Map 裁剪查询规划）。
    pub fn sealed_regions(&self) -> Vec<RegionMeta> {
        let mut regions: Vec<RegionMeta> = {
            let regions = self.regions.read();
            regions
                .values()
                .filter(|r| r.state == RegionState::Sealed)
                .cloned()
                .collect()
        };
        let zone_map_stats = self.zone_map_stats.read();
        for region in &mut regions {
            if let Some(stats) = zone_map_stats.get(&region.region_id) {
                region.stripe_stats = stats.clone();
            }
        }
        regions
    }

    /// 获取活跃 Region 的元数据。
    pub fn active_region(&self) -> Option<RegionMeta> {
        let active_id = self.active_region_id.load(Ordering::Relaxed);
        self.get_region(active_id)
    }

    /// 查找需要 GC 的 Region。
    pub fn regions_needing_gc(&self) -> Vec<u32> {
        let regions = self.regions.read();
        regions
            .values()
            .filter(|r| r.needs_gc())
            .map(|r| r.region_id)
            .collect()
    }

    /// 双时钟滞回版：用提前触发线（trigger_line）替代静态阈值。
    ///
    /// 2026-09-05 soak v11 优化（与审计 GC 同思想）：大周期到点或水位达
    /// 提前触发线时，用 trigger_line（threshold × trigger_ratio）选中 Region，
    /// 压缩后 dead_ratio 自然回落到低水位以下，不再在静态阈值附近抖动空转。
    pub fn regions_needing_gc_with_hysteresis(&self, trigger_line: f64, _low_watermark: f64) -> Vec<u32> {
        let regions = self.regions.read();
        regions
            .values()
            .filter(|r| r.state == RegionState::Sealed && r.dead_ratio() >= trigger_line)
            .map(|r| r.region_id)
            .collect()
    }

    /// 是否存在 dead_ratio ≥ 指定值的 Region（快速检查用，找到即短路）。
    pub fn has_region_above_dead_ratio(&self, ratio: f64) -> bool {
        let regions = self.regions.read();
        regions
            .values()
            .any(|r| r.state == RegionState::Sealed && r.dead_ratio() >= ratio)
    }

    /// Region 总数。
    pub fn region_count(&self) -> usize {
        let regions = self.regions.read();
        regions.len()
    }

    /// 所有 Region 的总记录数。
    pub fn total_record_count(&self) -> u64 {
        self.total_records.load(Ordering::Relaxed)
    }

    /// 使用 Zone Map 对已封印 Region 进行裁剪。
    /// 返回可能包含匹配记录的 Region ID 列表。
    pub fn prune_by_zone_map(&self, field: &str, condition: &ZoneMapCondition) -> Vec<u32> {
        let region_states: Vec<(u32, RegionState)> = {
            let regions = self.regions.read();
            regions
                .values()
                .map(|region| (region.region_id, region.state))
                .collect()
        };
        let zone_map_stats = self.zone_map_stats.read();
        let mut result = Vec::new();

        for (region_id, state) in region_states {
            match state {
                RegionState::Active => {
                    result.push(region_id);
                }
                RegionState::Sealed => match zone_map_stats.get(&region_id) {
                    Some(stats) if Self::region_might_match(stats, field, condition) => {
                        result.push(region_id);
                    }
                    Some(_) => {}
                    None => result.push(region_id),
                },
                RegionState::Sealing => {
                    result.push(region_id);
                }
            }
        }
        result
    }

    /// 检查已封印 Region 中是否有 Stripe 可能匹配条件。
    fn region_might_match(
        stripe_stats: &[StripeStats],
        field: &str,
        condition: &ZoneMapCondition,
    ) -> bool {
        for stripe in stripe_stats {
            let min = stripe.field_min.get(field);
            let max = stripe.field_max.get(field);

            match (min, max) {
                (Some(min_val), Some(max_val)) => {
                    if condition.might_match(min_val, max_val) {
                        return true;
                    }
                }
                _ => return true,
            }
        }
        false
    }

    /// 使用布隆过滤器对 Region 进行等值条件裁剪。
    /// 返回可能包含给定 field=value 的 Region ID。
    /// Active/Sealing Region 总是包含在内。
    pub fn bloom_prune_regions(&self, field: &str, value: &str) -> Vec<u32> {
        let regions = self.regions.read();
        let mut result = Vec::new();

        for region in regions.values() {
            match region.state {
                RegionState::Active | RegionState::Sealing => {
                    result.push(region.region_id);
                }
                RegionState::Sealed => {
                    if region.bloom_filters.might_contain(field, value) {
                        result.push(region.region_id);
                    }
                }
            }
        }
        result
    }
}
