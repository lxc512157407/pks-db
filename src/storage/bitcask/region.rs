/// Region 分区管理层
///
/// 第一版目标：
/// - 把单 journal 抽象成多 region journal
/// - 记录指针从「文件偏移」升级为「region_id + region 内偏移」
/// - 为后续 Zone Map / 字段索引 / sealed region 打基础
use super::format::{self, Record};
use super::journal::{BatchResult, Journal, SyncPolicy};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const OFFSET_BITS: u64 = 48;
const OFFSET_MASK: u64 = (1u64 << OFFSET_BITS) - 1;
const DEFAULT_MAX_REGION_BYTES: u64 = 64 * 1024 * 1024;

#[inline]
pub fn pack_record_ptr(region_id: u16, offset: u64) -> u64 {
    ((region_id as u64) << OFFSET_BITS) | (offset & OFFSET_MASK)
}

#[inline]
pub fn unpack_record_ptr(record_ptr: u64) -> (u16, u64) {
    ((record_ptr >> OFFSET_BITS) as u16, record_ptr & OFFSET_MASK)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionState {
    Open,
    Sealed,
}

#[derive(Debug, Clone, Default)]
pub struct KeyZoneMap {
    pub min_key: Option<Vec<u8>>,
    pub max_key: Option<Vec<u8>>,
}

impl KeyZoneMap {
    fn update(&mut self, key: &[u8]) {
        if self.min_key.as_ref().is_none_or(|min| key < min.as_slice()) {
            self.min_key = Some(key.to_vec());
        }
        if self.max_key.as_ref().is_none_or(|max| key > max.as_slice()) {
            self.max_key = Some(key.to_vec());
        }
    }
}

/// 单个数值字段的 Zone Map
#[derive(Debug, Clone, Default)]
pub struct FieldRange {
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl FieldRange {
    fn update(&mut self, value: f64) {
        if self.min.is_none_or(|min| value < min) {
            self.min = Some(value);
        }
        if self.max.is_none_or(|max| value > max) {
            self.max = Some(value);
        }
    }

    /// 判断查询范围 [low, high] 是否可能与本 region 有交集
    pub fn may_match(&self, low: f64, high: f64) -> bool {
        match (self.min, self.max) {
            (Some(rmin), Some(rmax)) => rmin <= high && rmax >= low,
            _ => true, // 无统计信息时保守返回 true
        }
    }
}

/// 所有字段的 Zone Map 集合
#[derive(Debug, Clone, Default)]
pub struct FieldZoneMap {
    /// field_name -> FieldRange
    pub fields: std::collections::HashMap<String, FieldRange>,
}

impl FieldZoneMap {
    fn update_from_value(&mut self, field: &str, value: &serde_json::Value) {
        if let Some(n) = value.as_f64() {
            self.fields.entry(field.to_string()).or_default().update(n);
        }
    }

    /// 判断指定字段的范围条件是否可能命中本 region
    pub fn may_match_field(&self, field: &str, low: f64, high: f64) -> bool {
        self.fields
            .get(field)
            .map_or(true, |range| range.may_match(low, high))
    }
}

/// 排序索引：按字段值排序的 (value, record_ptr) 数组，支持二分查找
#[derive(Debug, Clone, Default)]
pub struct SortedFieldIndex {
    /// 排序后的条目：(field_value_as_f64, record_ptr)
    pub entries: Vec<(f64, u64)>,
}

impl SortedFieldIndex {
    /// 二分查找范围 [low, high) 内的所有 record_ptr
    pub fn find_range(&self, low: f64, high: f64) -> Vec<u64> {
        let start = self.entries.partition_point(|(v, _)| *v < low);
        let end = self.entries.partition_point(|(v, _)| *v < high);
        self.entries[start..end].iter().map(|(_, ptr)| *ptr).collect()
    }
}

#[derive(Debug, Clone)]
pub struct RegionMeta {
    pub id: u16,
    pub state: RegionState,
    pub key_zone: KeyZoneMap,
    pub field_zone: FieldZoneMap,
    pub record_count: u64,
    pub file_size: u64,
    /// 排序索引：per-field 排序数组，封印时构建
    pub sorted_indexes: HashMap<String, SortedFieldIndex>,
}

impl RegionMeta {
    fn new(id: u16, state: RegionState, file_size: u64) -> Self {
        Self {
            id,
            state,
            key_zone: KeyZoneMap::default(),
            field_zone: FieldZoneMap::default(),
            record_count: 0,
            file_size,
            sorted_indexes: HashMap::new(),
        }
    }
}

pub struct RegionManager {
    base_path: PathBuf,
    regions: parking_lot::RwLock<HashMap<u16, Arc<Journal>>>,
    metas: parking_lot::RwLock<HashMap<u16, RegionMeta>>,
    active_region: AtomicU64,
    sync_policy: SyncPolicy,
    max_region_bytes: u64,
    memory: bool,
}

impl RegionManager {
    pub fn open(path: &Path, sync_policy: SyncPolicy) -> std::io::Result<Self> {
        let mut region_ids = discover_region_ids(path)?;
        if region_ids.is_empty() {
            region_ids.push(0);
        }
        region_ids.sort_unstable();

        let active_region = *region_ids.last().unwrap_or(&0);
        let mut regions = HashMap::new();
        let mut metas = HashMap::new();
        for region_id in &region_ids {
            let region_path = region_path(path, *region_id);
            let journal = Arc::new(Journal::open(&region_path, sync_policy)?);
            let state = if *region_id == active_region {
                RegionState::Open
            } else {
                RegionState::Sealed
            };
            let mut meta = RegionMeta::new(*region_id, state, journal.file_size());
            for (payload, _) in journal.recovery_scan()? {
                meta.record_count += 1;
                if let Ok(Record::Insert { key, value, .. }) = format::decode_record(&payload) {
                    meta.key_zone.update(key);
                    // 构建字段级 Zone Map
                    if let Ok(row) = serde_json::from_slice::<serde_json::Value>(value) {
                        if let Some(obj) = row.as_object() {
                            for (field, val) in obj {
                                meta.field_zone.update_from_value(field, val);
                            }
                        }
                    }
                }
            }
            metas.insert(*region_id, meta);
            regions.insert(*region_id, journal);
        }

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

    pub fn open_memory() -> std::io::Result<Self> {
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

    /// 零拷贝读取：通过回调访问 mmap 切片，避免 Vec<u8> 分配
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

    pub fn metas(&self) -> Vec<RegionMeta> {
        let mut metas: Vec<RegionMeta> = self.metas.read().values().cloned().collect();
        metas.sort_by_key(|meta| meta.id);
        metas
    }

    pub fn path(&self) -> &Path {
        &self.base_path
    }

    pub fn swap_file(&self, replacement_path: &Path) -> std::io::Result<()> {
        let region0 = self.get_region(0)?;
        region0.swap_file(replacement_path)?;

        if !self.memory {
            let mut regions = self.regions.write();
            let old_ids: Vec<u16> = regions.keys().copied().filter(|id| *id != 0).collect();
            for id in old_ids {
                regions.remove(&id);
                let _ = fs::remove_file(region_path(&self.base_path, id));
            }
        }

        let file_size = region0.file_size();
        let mut metas = self.metas.write();
        metas.clear();
        metas.insert(0, RegionMeta::new(0, RegionState::Open, file_size));
        self.active_region.store(0, Ordering::Release);
        Ok(())
    }

    fn get_region(&self, region_id: u16) -> std::io::Result<Arc<Journal>> {
        self.regions
            .read()
            .get(&region_id)
            .cloned()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, format!("region {} not found", region_id)))
    }

    fn update_region_meta(&self, region_id: u16, payload: &[u8], file_size: u64) {
        let mut metas = self.metas.write();
        let meta = metas
            .entry(region_id)
            .or_insert_with(|| RegionMeta::new(region_id, RegionState::Open, file_size));
        meta.file_size = file_size;
        meta.record_count += 1;
        if let Ok(Record::Insert { key, value, .. }) = format::decode_record(payload) {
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

    fn rotate_if_needed(&self, region_id: u16, journal: &Journal) -> std::io::Result<()> {
        if self.memory || journal.file_size() < self.max_region_bytes {
            return Ok(());
        }

        let next_region = region_id.saturating_add(1);
        let mut regions = self.regions.write();
        if regions.contains_key(&next_region) {
            self.metas
                .write()
                .entry(region_id)
                .and_modify(|meta| meta.state = RegionState::Sealed);
            self.active_region.store(next_region as u64, Ordering::Release);
            return Ok(());
        }

        // 封印前：构建排序索引
        self.build_sorted_indexes(region_id, journal);

        let path = region_path(&self.base_path, next_region);
        let next_journal = Arc::new(Journal::open(&path, self.sync_policy)?);
        regions.insert(next_region, next_journal.clone());

        let mut metas = self.metas.write();
        if let Some(meta) = metas.get_mut(&region_id) {
            meta.state = RegionState::Sealed;
            meta.file_size = journal.file_size();
        }
        metas.insert(next_region, RegionMeta::new(next_region, RegionState::Open, next_journal.file_size()));

        self.active_region.store(next_region as u64, Ordering::Release);
        Ok(())
    }

    /// 封印时构建排序索引：扫描所有记录，按字段值排序
    fn build_sorted_indexes(&self, region_id: u16, journal: &Journal) {
        use std::collections::HashMap;
        let mut field_values: HashMap<String, Vec<(f64, u64)>> = HashMap::new();

        // 扫描所有记录，提取数值字段
        if let Ok(records) = journal.recovery_scan() {
            for (payload, offset) in records {
                let record_ptr = pack_record_ptr(region_id, offset);
                if let Ok(Record::Insert { value, .. }) = format::decode_record(&payload) {
                    if let Ok(row) = serde_json::from_slice::<serde_json::Value>(value) {
                        if let Some(obj) = row.as_object() {
                            for (field, val) in obj {
                                if let Some(n) = val.as_f64() {
                                    field_values.entry(field.clone()).or_default().push((n, record_ptr));
                                }
                            }
                        }
                    }
                }
            }
        }

        // 排序每个字段的条目
        let mut sorted_indexes = HashMap::new();
        for (field, mut entries) in field_values {
            entries.sort_unstable_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            sorted_indexes.insert(field, SortedFieldIndex { entries });
        }

        // 写入 RegionMeta
        if let Some(meta) = self.metas.write().get_mut(&region_id) {
            meta.sorted_indexes = sorted_indexes;
        }
    }

    /// 在排序索引上做二分范围查找（封印区域专用）
    pub fn find_range_sorted(&self, region_id: u16, field: &str, low: f64, high: f64) -> Option<Vec<u64>> {
        let metas = self.metas.read();
        metas.get(&region_id)
            .and_then(|meta| meta.sorted_indexes.get(field))
            .map(|idx| idx.find_range(low, high))
    }
}

fn region_path(base_path: &Path, region_id: u16) -> PathBuf {
    if region_id == 0 {
        return base_path.to_path_buf();
    }

    let file_name = base_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("pksdb");
    base_path.with_file_name(format!("{}.r{:06}.journal", file_name, region_id))
}

fn discover_region_ids(base_path: &Path) -> std::io::Result<Vec<u16>> {
    let mut ids = Vec::new();
    if base_path.exists() {
        ids.push(0);
    }

    let Some(parent) = base_path.parent() else {
        return Ok(ids);
    };
    let Some(file_name) = base_path.file_name().and_then(|name| name.to_str()) else {
        return Ok(ids);
    };

    let prefix = format!("{}.r", file_name);
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(&prefix) || !name.ends_with(".journal") {
            continue;
        }
        let region_part = &name[prefix.len()..name.len() - ".journal".len()];
        if let Ok(region_id) = region_part.parse::<u16>() {
            ids.push(region_id);
        }
    }

    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::bitcask::format::{decode_record, encode_insert_payload, Record};

    #[test]
    fn test_pack_record_ptr_roundtrip() {
        let ptr = pack_record_ptr(42, 123456);
        assert_eq!(unpack_record_ptr(ptr), (42, 123456));
    }

    #[test]
    fn test_region_append_and_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.pksdb");
        let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
        let payload = encode_insert_payload(1, b"k", b"v", 0, false);
        let ptr = regions.append(&payload).unwrap();
        regions.sync().unwrap();

        let (region_id, _) = unpack_record_ptr(ptr);
        assert_eq!(region_id, 0);

        let metas = regions.metas();
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].state, RegionState::Open);
        assert_eq!(metas[0].record_count, 1);
        assert_eq!(metas[0].key_zone.min_key.as_deref(), Some(&b"k"[..]));
        assert_eq!(metas[0].key_zone.max_key.as_deref(), Some(&b"k"[..]));

        let recovered = regions.recovery_scan().unwrap();
        assert_eq!(recovered.len(), 1);
        match decode_record(&recovered[0].0).unwrap() {
            Record::Insert { ns_id, key, value, .. } => {
                assert_eq!(ns_id, 1);
                assert_eq!(key, b"k");
                assert_eq!(value, b"v");
            }
            _ => panic!("expected insert"),
        }
    }
}
