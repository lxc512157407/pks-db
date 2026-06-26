/// RegionManager 鏍稿績瀹炵幇锛歰pen/append/read/rotate/seal

use super::helpers::{
    build_sorted_indexes, discover_region_ids, pack_record_ptr, region_path, unpack_record_ptr,
};
use super::types::*;
use crate::storage::bitcask::format::{self, Record};
use crate::storage::bitcask::journal::{BatchResult, Journal, SyncPolicy};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub struct RegionManager {
    pub(crate) base_path: PathBuf,
    pub(crate) regions: parking_lot::RwLock<HashMap<u16, Arc<Journal>>>,
    pub(crate) metas: parking_lot::RwLock<HashMap<u16, RegionMeta>>,
    active_region: AtomicU64,
    sync_policy: SyncPolicy,
    max_region_bytes: u64,
    memory: bool,
}

impl RegionManager {
    /// 鎵撳紑纾佺洏妯″紡鐨?RegionManager
    pub fn open(path: &Path, sync_policy: SyncPolicy) -> std::io::Result<Self> {
        let mut region_ids = discover_region_ids(path)?;
        if region_ids.is_empty() {
            region_ids.push(0);
        }
        region_ids.sort_unstable();

        let active_region = *region_ids.last().unwrap_or(&0);
        let (regions, metas) =
            Self::load_regions(path, &region_ids, active_region, sync_policy)?;

        Ok(Self {
            base_path: path.to_path_buf(),
            regions: parking_lot::RwLock::new(regions),
            metas: parking_lot::RwLock::new(metas),
            active_region: AtomicU64::new(active_region as u64),
            sync_policy,
            max_region_bytes: DEFAULT_MAX_REGION_BYTES,
            memory: false,
        })
    }

    /// 鍔犺浇鎵€鏈?region 鐨?journal 鍜?metadata
    fn load_regions(
        path: &Path,
        region_ids: &[u16],
        active_region: u16,
        sync_policy: SyncPolicy,
    ) -> std::io::Result<(HashMap<u16, Arc<Journal>>, HashMap<u16, RegionMeta>)> {
        let mut regions = HashMap::new();
        let mut metas = HashMap::new();
        for region_id in region_ids {
            let rp = region_path(path, *region_id);
            let journal = Arc::new(Journal::open(&rp, sync_policy)?);
            let state = if *region_id == active_region {
                RegionState::Open
            } else {
                RegionState::Sealed
            };
            let meta = Self::build_meta_from_journal(*region_id, state, &journal);
            metas.insert(*region_id, meta);
            regions.insert(*region_id, journal);
        }
        Ok((regions, metas))
    }

    /// 鎵弿 journal 鏋勫缓 RegionMeta
    fn build_meta_from_journal(region_id: u16, state: RegionState, journal: &Journal) -> RegionMeta {
        let mut meta = RegionMeta::new(region_id, state, journal.file_size());
        if let Ok(records) = journal.recovery_scan() {
            for (payload, _) in records {
                meta.record_count += 1;
                if let Ok(Record::Insert { key, value, .. }) = format::decode_record(&payload) {
                    meta.key_zone.update(key);
                    if let Ok(row) = serde_json::from_slice::<serde_json::Value>(value) {
                        if let Some(obj) = row.as_object() {
                            for (field, val) in obj {
                                meta.field_zone.update_from_value(field, val);
                            }
                        }
                    }
                }
            }
        }
        meta
    }

    /// 鎵撳紑绾唴瀛樻ā寮?    pub fn open_memory() -> std::io::Result<Self> {
        let journal = Arc::new(Journal::open_memory()?);
        let mut regions = HashMap::new();
        let mut metas = HashMap::new();
        metas.insert(0, RegionMeta::new(0, RegionState::Open, journal.file_size()));
        regions.insert(0, journal);
        Ok(Self {
            base_path: PathBuf::from(":memory:"),
            regions: parking_lot::RwLock::new(regions),
            metas: parking_lot::RwLock::new(metas),
            active_region: AtomicU64::new(0),
            sync_policy: SyncPolicy::OnFlush,
            max_region_bytes: DEFAULT_MAX_REGION_BYTES,
            memory: true,
        })
    }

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

    /// 闆舵嫹璐濊鍙?    #[inline]
    pub fn read_zero_copy<F, R>(&self, record_ptr: u64, len: usize, f: F) -> std::io::Result<R>
    where
        F: FnOnce(&[u8]) -> R,
    {
        let (region_id, offset) = unpack_record_ptr(record_ptr);
        self.get_region(region_id)?.read_zero_copy(offset, len, f)
    }

    /// 棰勫彇 mmap 鏁版嵁鍒?CPU cache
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

    pub fn metas(&self) -> Vec<RegionMeta> {
        let mut metas: Vec<RegionMeta> = self.metas.read().values().cloned().collect();
        metas.sort_by_key(|meta| meta.id);
        metas
    }

    pub fn path(&self) -> &Path {
        &self.base_path
    }

    /// 浠?record_ptr 瑙ｅ寘 region_id
    #[inline]
    pub fn region_id_of(record_ptr: u64) -> u16 {
        (record_ptr >> 48) as u16
    }

    pub fn swap_file(&self, replacement_path: &Path) -> std::io::Result<()> {
        let region0 = self.get_region(0)?;
        region0.swap_file(replacement_path)?;
        if !self.memory {
            self.cleanup_old_regions();
        }
        let file_size = region0.file_size();
        let mut metas = self.metas.write();
        metas.clear();
        metas.insert(0, RegionMeta::new(0, RegionState::Open, file_size));
        self.active_region.store(0, Ordering::Release);
        Ok(())
    }

    fn cleanup_old_regions(&self) {
        let mut regions = self.regions.write();
        let old_ids: Vec<u16> = regions.keys().copied().filter(|id| *id != 0).collect();
        for id in old_ids {
            regions.remove(&id);
            let _ = fs::remove_file(region_path(&self.base_path, id));
        }
    }

    fn get_region(&self, region_id: u16) -> std::io::Result<Arc<Journal>> {
        self.regions
            .read()
            .get(&region_id)
            .cloned()
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("region {} not found", region_id),
                )
            })
    }

    pub fn get_journal(&self, region_id: u16) -> Option<Arc<Journal>> {
        self.regions.read().get(&region_id).cloned()
    }

    fn update_region_meta(&self, region_id: u16, payload: &[u8], file_size: u64) {
        let mut metas = self.metas.write();
        let meta = metas
            .entry(region_id)
            .or_insert_with(|| RegionMeta::new(region_id, RegionState::Open, file_size));
        meta.file_size = file_size;
        meta.record_count += 1;
        if let Ok(Record::Insert { key, .. }) = format::decode_record(payload) {
            meta.key_zone.update(key);
        }
    }

    fn rotate_if_needed(&self, region_id: u16, journal: &Journal) -> std::io::Result<()> {
        if self.memory || journal.file_size() < self.max_region_bytes {
            return Ok(());
        }
        let next_region = region_id.saturating_add(1);
        if self.regions.read().contains_key(&next_region) {
            self.seal_and_activate(region_id, next_region);
            return Ok(());
        }
        self.do_rotate(region_id, next_region, journal)
    }

    fn seal_and_activate(&self, region_id: u16, next_region: u16) {
        self.metas
            .write()
            .entry(region_id)
            .and_modify(|meta| meta.state = RegionState::Sealed);
        self.active_region.store(next_region as u64, Ordering::Release);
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
            metas.insert(next_region, RegionMeta::new(next_region, RegionState::Open, next_file_size));
        }
        self.active_region.store(next_region as u64, Ordering::Release);
        Ok(())
    }

    /// 鍦ㄦ帓搴忕储寮曚笂鍋氫簩鍒嗚寖鍥存煡鎵?    pub fn find_range_sorted(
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
