use super::super::helpers::{build_sorted_indexes, region_path};
use super::super::types::*;
/// RegionManager 轮转和封印逻辑
use super::core::RegionManager;
use crate::storage::bitcask::journal::Journal;
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl RegionManager {
    pub(crate) fn rotate_if_needed(
        &self,
        region_id: u16,
        journal: &Journal,
    ) -> std::io::Result<()> {
        // A35: rotate before sync CAMAL region_size
        self.sync_camal_region_size();

        if self.memory || journal.file_size() < self.max_region_bytes.load(Ordering::Acquire) {
            return Ok(());
        }
        let next_region = region_id.saturating_add(1);
        if self.regions.read().contains_key(&next_region) {
            // 🔴-18.28 修复：early-return seal 路径也要先 sync journal。
            if !self.memory {
                journal.sync()?;
            }
            self.seal_and_activate(region_id, next_region);
            return Ok(());
        }
        self.do_rotate(region_id, next_region, journal)
    }

    /// A35: sync CAMAL region_size to max_region_bytes before rotate decision
    fn sync_camal_region_size(&self) {
        if let Some(params) = self
            .camal_cache
            .get()
            .and_then(|c| c.get_latest_camal_params())
        {
            let camal_bytes = params.region_size_mb * 1024 * 1024;
            let current = self.max_region_bytes.load(Ordering::Acquire);
            if camal_bytes != current {
                self.max_region_bytes.store(camal_bytes, Ordering::Release);
                tracing::debug!(
                    camal_region_mb = params.region_size_mb,
                    old_bytes = current,
                    new_bytes = camal_bytes,
                    "CAMAL: rotate sync region_size"
                );
            }
        }
    }

    pub(crate) fn seal_and_activate(&self, region_id: u16, next_region: u16) {
        self.metas
            .write()
            .entry(region_id)
            .and_modify(|meta| meta.state = RegionState::Sealed);
        self.active_region
            .store(next_region as u64, Ordering::Release);
    }

    fn do_rotate(
        &self,
        region_id: u16,
        next_region: u16,
        journal: &Journal,
    ) -> std::io::Result<()> {
        // 🔴-18.28 修复：seal 前先 sync 被 sealed 的 region journal。
        // 原实现直接设 state=Sealed 不调 sync——sealed region 尾部可能丢失，
        // 恢复时 recovery_scan 遇到 CRC 不匹配就停，最新写入不可达。
        if !self.memory {
            journal.sync()?;
        }

        let (sorted_indexes, field_zone, field_zones_by_ns) =
            build_sorted_indexes(region_id, journal);
        let path = region_path(&self.base_path, next_region);
        let next_journal = Arc::new(Journal::open(&path, self.sync_policy)?);
        let next_file_size = next_journal.file_size();
        {
            let mut regions = self.regions.write();
            if regions.contains_key(&next_region) {
                self.seal_and_activate(region_id, next_region);
                return Ok(());
            }
            regions.insert(next_region, next_journal);
        }
        // 🟠-18.41 已知风险：regions.insert 成功后 metas.insert 在分离的 write lock scope 中。
        // 若 panic 发生在两步之间，active_region 仍是旧 region，
        // 但新 region 已存在于 regions map 而无对应 meta → 恢复/查询时不一致。
        // 当前假设：rotate 极短且 production panic 极罕见；修复需重构为 prepare-then-commit。
        {
            let mut metas = self.metas.write();
            if let Some(meta) = metas.get_mut(&region_id) {
                meta.state = RegionState::Sealed;
                meta.file_size = journal.file_size();
                meta.field_zone = field_zone;
                meta.field_zones_by_ns = field_zones_by_ns;
                meta.sorted_indexes = sorted_indexes;
            }
            metas.insert(
                next_region,
                RegionMeta::new(next_region, RegionState::Open, next_file_size),
            );
        }
        self.active_region
            .store(next_region as u64, Ordering::Release);
        Ok(())
    }

    /// 在排序索引上做二分范围查找
    pub fn find_range_sorted(
        &self,
        region_id: u16,
        field: &str,
        low: f64,
        high: f64,
    ) -> Option<Vec<u64>> {
        let metas = self.metas.read();
        metas
            .get(&region_id)
            .and_then(|meta| meta.sorted_indexes.get(field))
            .map(|idx| idx.find_range(low, high))
    }

    /// B69: 检查指定 region 是否有该字段的排序索引
    pub fn has_sorted_index(&self, region_id: u16, field: &str) -> bool {
        let metas = self.metas.read();
        metas
            .get(&region_id)
            .map(|meta| meta.sorted_indexes.contains_key(field))
            .unwrap_or(false)
    }
}
