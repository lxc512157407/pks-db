use super::super::helpers::{build_sorted_indexes, region_path};
use super::super::types::*;
/// RegionManager 轮转和封印逻辑
use super::core::RegionManager;
use crate::storage::bitcask::journal::Journal;
use std::sync::atomic::Ordering;
use std::sync::Arc;

impl RegionManager {
    pub(crate) fn rotate_if_needed(
        &self,
        region_id: u16,
        journal: &Journal,
    ) -> std::io::Result<()> {
        if self.memory || journal.file_size() < self.max_region_bytes.load(Ordering::Acquire) {
            return Ok(());
        }
        let next_region = region_id.saturating_add(1);
        if self.regions.read().contains_key(&next_region) {
            self.seal_and_activate(region_id, next_region);
            return Ok(());
        }
        self.do_rotate(region_id, next_region, journal)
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
        let (sorted_indexes, field_zone) = build_sorted_indexes(region_id, journal);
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
        {
            let mut metas = self.metas.write();
            if let Some(meta) = metas.get_mut(&region_id) {
                meta.state = RegionState::Sealed;
                meta.file_size = journal.file_size();
                meta.field_zone = field_zone;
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
}
