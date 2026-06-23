use super::super::helpers::{pack_record_ptr, parse_value_to_json, unpack_record_ptr};
/// RegionManager 追加/读取/同步操作
use super::core::RegionManager;
use crate::storage::bitcask::format;
use crate::storage::bitcask::journal::{BatchResult, Journal};
use crate::storage::bitcask::vlog::ScanMode;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

impl RegionManager {
    pub fn append(&self, payload: &[u8]) -> std::io::Result<u64> {
        let region_id = self.active_region.load(Ordering::Acquire) as u16;
        let journal = self.get_region(region_id)?;
        let offset = journal.append(payload)?;
        let record_ptr = pack_record_ptr(region_id, offset);
        self.update_region_meta(region_id, payload, journal.file_size());
        self.rotate_if_needed(region_id, &journal)?;
        Ok(record_ptr)
    }

    pub fn append_batch(&self, payloads: &[&[u8]]) -> std::io::Result<BatchResult> {
        let region_id = self.active_region.load(Ordering::Acquire) as u16;
        let journal = self.get_region(region_id)?;
        let batch = journal.append_batch(payloads)?;
        for payload in payloads {
            self.update_region_meta(region_id, payload, journal.file_size());
        }
        let offsets = batch
            .offsets
            .into_iter()
            .map(|offset| pack_record_ptr(region_id, offset))
            .collect();
        self.rotate_if_needed(region_id, &journal)?;
        Ok(BatchResult { offsets })
    }

    pub fn read_at(&self, record_ptr: u64, len: usize) -> std::io::Result<Vec<u8>> {
        let (region_id, offset) = unpack_record_ptr(record_ptr);
        self.get_region(region_id)?.read_at(offset, len)
    }

    /// 零拷贝读取
    #[inline]
    pub fn read_zero_copy<F, R>(&self, record_ptr: u64, len: usize, f: F) -> std::io::Result<R>
    where
        F: FnOnce(&[u8]) -> R,
    {
        let (region_id, offset) = unpack_record_ptr(record_ptr);
        self.get_region(region_id)?.read_zero_copy(offset, len, f)
    }

    /// 预取 mmap 数据到 CPU cache
    #[inline]
    pub fn prefetch_at(&self, record_ptr: u64) {
        let (region_id, offset) = unpack_record_ptr(record_ptr);
        if let Some(journal) = self.regions.read().get(&region_id) {
            journal.prefetch_at(offset);
        }
    }

    pub fn recovery_scan(&self) -> std::io::Result<Vec<(Vec<u8>, u64)>> {
        let regions = self.regions.read();
        let mut ids: Vec<u16> = regions.keys().copied().collect();
        ids.sort_unstable();
        let mut records = Vec::new();
        for region_id in ids {
            if let Some(journal) = regions.get(&region_id) {
                for (payload, offset) in journal.recovery_scan()? {
                    records.push((payload, pack_record_ptr(region_id, offset)));
                }
            }
        }
        Ok(records)
    }

    pub fn sync(&self) -> std::io::Result<()> {
        for journal in self.regions.read().values() {
            journal.sync()?;
        }
        Ok(())
    }

    /// 对所有 region journal 设置 mmap 预取策略（eMMC 读优化）
    ///
    /// 在全表扫描前调用 `advise_all(FullScan)`，点查前调用 `advise_all(PointLookup)`。
    pub fn advise_all(&self, mode: ScanMode) -> std::io::Result<()> {
        for journal in self.regions.read().values() {
            journal.advise_access_pattern(mode)?;
        }
        Ok(())
    }

    pub fn metas(&self) -> Vec<super::super::types::RegionMeta> {
        let mut metas: Vec<super::super::types::RegionMeta> =
            self.metas.read().values().cloned().collect();
        metas.sort_by_key(|meta| meta.id);
        metas
    }

    pub fn path(&self) -> &Path {
        &self.base_path
    }

    pub fn region_id_of(record_ptr: u64) -> u16 {
        (record_ptr >> 48) as u16
    }

    pub fn swap_file(&self, replacement_path: &Path) -> std::io::Result<()> {
        let region0 = self.get_region(0)?;
        region0.swap_file(replacement_path)?;
        if !self.memory {
            self.cleanup_old_regions();
        }
        self.rebuild_region0_meta(&region0);
        self.active_region.store(0, Ordering::Release);
        Ok(())
    }

    pub fn get_journal(&self, region_id: u16) -> Option<Arc<Journal>> {
        self.regions.read().get(&region_id).cloned()
    }

    fn update_region_meta(&self, region_id: u16, payload: &[u8], file_size: u64) {
        let mut metas = self.metas.write();
        let meta = metas.entry(region_id).or_insert_with(|| {
            super::super::types::RegionMeta::new(
                region_id,
                super::super::types::RegionState::Open,
                file_size,
            )
        });
        meta.file_size = file_size;
        meta.record_count += 1;
        match format::decode_record(payload) {
            Ok(format::Record::Insert { key, value, .. }) => {
                meta.key_zone.update(key);
                if let Some(row) = parse_value_to_json(value) {
                    if let Some(obj) = row.as_object() {
                        for (field, val) in obj {
                            meta.field_zone.update_from_value(field, val);
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(
                    region_id,
                    error = %e,
                    "decode_record failed, Zone Map will be incomplete"
                );
            }
        }
    }

    fn cleanup_old_regions(&self) {
        let mut regions = self.regions.write();
        let old_ids: Vec<u16> = regions.keys().copied().filter(|id| *id != 0).collect();
        for id in old_ids {
            regions.remove(&id);
            let _ = std::fs::remove_file(super::super::helpers::region_path(&self.base_path, id));
        }
    }

    fn rebuild_region0_meta(&self, journal: &Journal) {
        let mut meta = super::super::types::RegionMeta::new(
            0,
            super::super::types::RegionState::Open,
            journal.file_size(),
        );
        if let Ok(records) = journal.recovery_scan() {
            for (payload, _) in records {
                Self::apply_payload_to_meta(&mut meta, &payload);
            }
        }
        let mut metas = self.metas.write();
        metas.clear();
        metas.insert(0, meta);
    }

    fn apply_payload_to_meta(meta: &mut super::super::types::RegionMeta, payload: &[u8]) {
        meta.record_count += 1;
        if let Ok(format::Record::Insert { key, value, .. }) = format::decode_record(payload) {
            meta.key_zone.update(key);
            if let Some(row) = parse_value_to_json(value) {
                if let Some(obj) = row.as_object() {
                    for (field, val) in obj {
                        meta.field_zone.update_from_value(field, val);
                    }
                }
            }
        }
    }
}
