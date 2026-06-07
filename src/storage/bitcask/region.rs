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

    /// 获取指定 region 的 Journal 引用（供批量扫描使用，避免 per-record RwLock）
    #[inline]
    pub fn get_journal(&self, region_id: u16) -> Option<Arc<Journal>> {
        self.regions.read().get(&region_id).cloned()
    }

    /// 从 record_ptr 解包 region_id（供批量扫描使用）
    #[inline]
    pub fn region_id_of(record_ptr: u64) -> u16 {
        (record_ptr >> 48) as u16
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
    use crate::storage::bitcask::format::{decode_record, encode_insert_payload, encode_remove_payload, Record};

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

    // ── pack/unpack 边界测试 ──────────────────────────────────────────

    #[test]
    fn test_pack_unpack_zero_region_zero_offset() {
        let ptr = pack_record_ptr(0, 0);
        assert_eq!(ptr, 0);
        let (rid, off) = unpack_record_ptr(ptr);
        assert_eq!(rid, 0);
        assert_eq!(off, 0);
    }

    #[test]
    fn test_pack_unpack_max_region_id() {
        let ptr = pack_record_ptr(u16::MAX, 100);
        let (rid, off) = unpack_record_ptr(ptr);
        assert_eq!(rid, u16::MAX);
        assert_eq!(off, 100);
    }

    #[test]
    fn test_pack_unpack_offset_at_mask_boundary() {
        // OFFSET_MASK = (1 << 48) - 1
        let max_offset = OFFSET_MASK;
        let ptr = pack_record_ptr(1, max_offset);
        let (rid, off) = unpack_record_ptr(ptr);
        assert_eq!(rid, 1);
        assert_eq!(off, max_offset);
    }

    #[test]
    fn test_pack_offset_truncation_above_mask() {
        // 当 offset 的高位被设置时，pack 会通过 & OFFSET_MASK 截断
        let big_offset = OFFSET_MASK + 1; // 第 49 位被设置
        let ptr = pack_record_ptr(0, big_offset);
        let (rid, off) = unpack_record_ptr(ptr);
        assert_eq!(rid, 0); // region_id 不受影响，offset 被截断
        assert_eq!(off, 0); // OFFSET_MASK + 1 被截断为 0
    }

    #[test]
    fn test_unpack_record_ptr_all_bits_set() {
        let ptr: u64 = 0xFFFF_FFFF_FFFF_FFFF;
        let (rid, off) = unpack_record_ptr(ptr);
        assert_eq!(rid, 0xFFFF);
        assert_eq!(off, OFFSET_MASK); // 低 48 位全 1
    }

    #[test]
    fn test_pack_unpack_roundtrip_max_values() {
        let ptr = pack_record_ptr(u16::MAX, OFFSET_MASK);
        let (rid, off) = unpack_record_ptr(ptr);
        assert_eq!(rid, u16::MAX);
        assert_eq!(off, OFFSET_MASK);
    }

    // ── KeyZoneMap 测试 ───────────────────────────────────────────────

    #[test]
    fn test_key_zone_map_update_single_key() {
        let mut zone = KeyZoneMap::default();
        zone.update(b"hello");
        assert_eq!(zone.min_key.as_deref(), Some(&b"hello"[..]));
        assert_eq!(zone.max_key.as_deref(), Some(&b"hello"[..]));
    }

    #[test]
    fn test_key_zone_map_update_multiple_keys() {
        let mut zone = KeyZoneMap::default();
        zone.update(b"mango");
        zone.update(b"apple");
        zone.update(b"zebra");
        zone.update(b"banana");
        assert_eq!(zone.min_key.as_deref(), Some(&b"apple"[..]));
        assert_eq!(zone.max_key.as_deref(), Some(&b"zebra"[..]));
    }

    #[test]
    fn test_key_zone_map_empty_default() {
        let zone = KeyZoneMap::default();
        assert!(zone.min_key.is_none());
        assert!(zone.max_key.is_none());
    }

    // ── FieldRange::may_match 测试 ────────────────────────────────────

    #[test]
    fn test_field_range_may_match_exact_overlap() {
        let fr = FieldRange {
            min: Some(10.0),
            max: Some(20.0),
        };
        assert!(fr.may_match(10.0, 20.0));
    }

    #[test]
    fn test_field_range_may_match_query_inside_range() {
        let fr = FieldRange {
            min: Some(10.0),
            max: Some(20.0),
        };
        assert!(fr.may_match(12.0, 18.0));
    }

    #[test]
    fn test_field_range_may_match_query_overlaps_left() {
        let fr = FieldRange {
            min: Some(10.0),
            max: Some(20.0),
        };
        assert!(fr.may_match(5.0, 15.0));
    }

    #[test]
    fn test_field_range_may_match_query_overlaps_right() {
        let fr = FieldRange {
            min: Some(10.0),
            max: Some(20.0),
        };
        assert!(fr.may_match(15.0, 25.0));
    }

    #[test]
    fn test_field_range_may_match_query_encloses_range() {
        let fr = FieldRange {
            min: Some(10.0),
            max: Some(20.0),
        };
        assert!(fr.may_match(0.0, 30.0));
    }

    #[test]
    fn test_field_range_no_match_below() {
        let fr = FieldRange {
            min: Some(10.0),
            max: Some(20.0),
        };
        assert!(!fr.may_match(0.0, 9.0));
    }

    #[test]
    fn test_field_range_no_match_above() {
        let fr = FieldRange {
            min: Some(10.0),
            max: Some(20.0),
        };
        assert!(!fr.may_match(21.0, 30.0));
    }

    #[test]
    fn test_field_range_may_match_no_stats() {
        let fr = FieldRange {
            min: None,
            max: None,
        };
        // 无统计信息时保守返回 true
        assert!(fr.may_match(0.0, 100.0));
    }

    #[test]
    fn test_field_range_may_match_point_query_at_boundary() {
        let fr = FieldRange {
            min: Some(5.0),
            max: Some(5.0),
        };
        assert!(fr.may_match(5.0, 5.0));
        assert!(!fr.may_match(4.0, 4.0));
        assert!(!fr.may_match(6.0, 6.0));
    }

    // ── FieldZoneMap 测试 ─────────────────────────────────────────────

    #[test]
    fn test_field_zone_map_may_match_field_existing() {
        let mut fzm = FieldZoneMap::default();
        fzm.update_from_value("age", &serde_json::json!(25));
        fzm.update_from_value("age", &serde_json::json!(35));
        fzm.update_from_value("age", &serde_json::json!(18));

        assert!(fzm.may_match_field("age", 18.0, 35.0));
        assert!(fzm.may_match_field("age", 20.0, 30.0));
        assert!(!fzm.may_match_field("age", 36.0, 50.0));
        assert!(!fzm.may_match_field("age", 0.0, 17.0));
    }

    #[test]
    fn test_field_zone_map_may_match_field_missing() {
        let fzm = FieldZoneMap::default();
        // 字段不存在时保守返回 true
        assert!(fzm.may_match_field("nonexistent", 0.0, 100.0));
    }

    #[test]
    fn test_field_zone_map_may_match_field_non_numeric() {
        let mut fzm = FieldZoneMap::default();
        fzm.update_from_value("name", &serde_json::json!("alice"));
        // 字符串值不更新数值字段，所以字段不存在
        assert!(fzm.may_match_field("name", 0.0, 100.0));
    }

    // ── SortedFieldIndex::find_range 测试 ─────────────────────────────

    #[test]
    fn test_sorted_field_index_find_range_basic() {
        let idx = SortedFieldIndex {
            entries: vec![
                (1.0, 100),
                (3.0, 200),
                (5.0, 300),
                (7.0, 400),
                (9.0, 500),
            ],
        };
        // [low=3, high=8) 应返回 3.0 和 5.0 和 7.0 对应的 ptr
        let result = idx.find_range(3.0, 8.0);
        assert_eq!(result, vec![200, 300, 400]);
    }

    #[test]
    fn test_sorted_field_index_find_range_no_match() {
        let idx = SortedFieldIndex {
            entries: vec![(1.0, 100), (2.0, 200), (3.0, 300)],
        };
        let result = idx.find_range(10.0, 20.0);
        assert!(result.is_empty());
    }

    #[test]
    fn test_sorted_field_index_find_range_empty_index() {
        let idx = SortedFieldIndex { entries: vec![] };
        let result = idx.find_range(0.0, 100.0);
        assert!(result.is_empty());
    }

    #[test]
    fn test_sorted_field_index_find_range_all_match() {
        let idx = SortedFieldIndex {
            entries: vec![(1.0, 10), (2.0, 20), (3.0, 30)],
        };
        let result = idx.find_range(0.0, 10.0);
        assert_eq!(result, vec![10, 20, 30]);
    }

    #[test]
    fn test_sorted_field_index_find_range_left_exclusive() {
        // find_range 使用 [low, high) 半开区间
        let idx = SortedFieldIndex {
            entries: vec![(1.0, 10), (2.0, 20), (3.0, 30)],
        };
        // low=2.0 → 不包含 1.0，包含 2.0
        let result = idx.find_range(2.0, 4.0);
        assert_eq!(result, vec![20, 30]);
    }

    #[test]
    fn test_sorted_field_index_find_range_high_exclusive() {
        let idx = SortedFieldIndex {
            entries: vec![(1.0, 10), (2.0, 20), (3.0, 30)],
        };
        // high=2.0 → 不包含 2.0（严格 < high）
        let result = idx.find_range(0.0, 2.0);
        assert_eq!(result, vec![10]);
    }

    #[test]
    fn test_sorted_field_index_find_range_single_element() {
        let idx = SortedFieldIndex {
            entries: vec![(5.0, 42)],
        };
        let result = idx.find_range(5.0, 6.0);
        assert_eq!(result, vec![42]);
    }

    // ── RegionManager::open_memory 测试 ───────────────────────────────

    #[test]
    fn test_region_manager_open_memory() {
        let regions = RegionManager::open_memory().unwrap();
        let payload = encode_insert_payload(1, b"k1", b"v1", 0, false);
        let ptr = regions.append(&payload).unwrap();

        let (rid, _off) = unpack_record_ptr(ptr);
        assert_eq!(rid, 0);

        let metas = regions.metas();
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].id, 0);
        assert_eq!(metas[0].record_count, 1);
    }

    #[test]
    fn test_region_manager_open_memory_path() {
        let regions = RegionManager::open_memory().unwrap();
        assert_eq!(regions.path(), Path::new(":memory:"));
    }

    // ── RegionManager 批量追加测试 ────────────────────────────────────

    #[test]
    fn test_region_manager_append_batch() {
        let regions = RegionManager::open_memory().unwrap();
        let p1 = encode_insert_payload(1, b"k1", b"v1", 0, false);
        let p2 = encode_insert_payload(1, b"k2", b"v2", 0, false);
        let p3 = encode_insert_payload(2, b"k3", b"v3", 100, false);

        let result = regions.append_batch(&[&p1, &p2, &p3]).unwrap();
        assert_eq!(result.offsets.len(), 3);

        // 每个 ptr 的 region_id 都应为 0
        for ptr in &result.offsets {
            let (rid, _) = unpack_record_ptr(*ptr);
            assert_eq!(rid, 0);
        }

        // sync 后 recovery_scan 应能恢复全部 3 条
        regions.sync().unwrap();
        let recovered = regions.recovery_scan().unwrap();
        assert_eq!(recovered.len(), 3);
    }

    #[test]
    fn test_region_manager_append_batch_empty() {
        let regions = RegionManager::open_memory().unwrap();
        let result = regions.append_batch(&[]).unwrap();
        assert!(result.offsets.is_empty());

        let recovered = regions.recovery_scan().unwrap();
        assert!(recovered.is_empty());
    }

    // ── RegionManager::sync 测试 ──────────────────────────────────────

    #[test]
    fn test_region_manager_sync_empty() {
        let regions = RegionManager::open_memory().unwrap();
        // 空 region sync 不应 panic
        regions.sync().unwrap();
    }

    #[test]
    fn test_region_manager_sync_after_append() {
        let regions = RegionManager::open_memory().unwrap();
        let payload = encode_insert_payload(1, b"k", b"v", 0, false);
        regions.append(&payload).unwrap();
        regions.sync().unwrap();
    }

    #[test]
    fn test_region_manager_sync_after_batch() {
        let regions = RegionManager::open_memory().unwrap();
        let p1 = encode_insert_payload(1, b"a", b"1", 0, false);
        let p2 = encode_insert_payload(1, b"b", b"2", 0, false);
        regions.append_batch(&[&p1, &p2]).unwrap();
        regions.sync().unwrap();
    }

    // ── RegionManager::metas 多次追加测试 ─────────────────────────────

    #[test]
    fn test_region_manager_metas_after_multiple_appends() {
        let regions = RegionManager::open_memory().unwrap();

        let p1 = encode_insert_payload(1, b"alpha", b"v1", 0, false);
        let p2 = encode_insert_payload(1, b"gamma", b"v2", 0, false);
        let p3 = encode_insert_payload(1, b"beta", b"v3", 0, false);

        regions.append(&p1).unwrap();
        regions.append(&p2).unwrap();
        regions.append(&p3).unwrap();

        let metas = regions.metas();
        assert_eq!(metas.len(), 1);
        let meta = &metas[0];
        assert_eq!(meta.record_count, 3);
        assert_eq!(meta.state, RegionState::Open);

        // key zone 应追踪 min/max
        assert_eq!(meta.key_zone.min_key.as_deref(), Some(&b"alpha"[..]));
        assert_eq!(meta.key_zone.max_key.as_deref(), Some(&b"gamma"[..]));
    }

    #[test]
    fn test_region_manager_metas_key_zone_after_batch() {
        let regions = RegionManager::open_memory().unwrap();

        let p1 = encode_insert_payload(1, b"zzz", b"v1", 0, false);
        let p2 = encode_insert_payload(1, b"aaa", b"v2", 0, false);
        let p3 = encode_insert_payload(1, b"mmm", b"v3", 0, false);

        regions.append_batch(&[&p1, &p2, &p3]).unwrap();

        let metas = regions.metas();
        let meta = &metas[0];
        assert_eq!(meta.record_count, 3);
        assert_eq!(meta.key_zone.min_key.as_deref(), Some(&b"aaa"[..]));
        assert_eq!(meta.key_zone.max_key.as_deref(), Some(&b"zzz"[..]));
    }

    // ── RegionManager 文件模式测试 ────────────────────────────────────

    #[test]
    fn test_region_manager_file_mode_open_and_recover() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.pksdb");
        let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();

        let p1 = encode_insert_payload(1, b"k1", b"v1", 0, false);
        let p2 = encode_insert_payload(1, b"k2", b"v2", 0, false);
        regions.append(&p1).unwrap();
        regions.append(&p2).unwrap();
        regions.sync().unwrap();

        let recovered = regions.recovery_scan().unwrap();
        assert_eq!(recovered.len(), 2);
    }

    #[test]
    fn test_region_manager_read_at() {
        let regions = RegionManager::open_memory().unwrap();
        let payload = encode_insert_payload(1, b"k", b"v", 0, false);
        let ptr = regions.append(&payload).unwrap();

        let read_data = regions.read_at(ptr, payload.len()).unwrap();
        assert_eq!(read_data, payload);
    }

    // ── region_id_of 辅助函数测试 ─────────────────────────────────────

    #[test]
    fn test_region_id_of() {
        let ptr = pack_record_ptr(42, 123456);
        assert_eq!(RegionManager::region_id_of(ptr), 42);
    }

    #[test]
    fn test_region_id_of_zero() {
        let ptr = pack_record_ptr(0, 0);
        assert_eq!(RegionManager::region_id_of(ptr), 0);
    }

    #[test]
    fn test_region_id_of_max() {
        let ptr = pack_record_ptr(u16::MAX, OFFSET_MASK);
        assert_eq!(RegionManager::region_id_of(ptr), u16::MAX);
    }

    // ── Region 持久化与恢复 ──────────────────────────────────────────

    #[test]
    fn test_region_manager_reopen_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("persist.pksdb");

        // 第一次打开：写入 5 条记录
        {
            let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
            for i in 0..5u32 {
                let key = format!("pk_{:04}", i);
                let val = format!("pv_{:04}", i);
                let payload = encode_insert_payload(1, key.as_bytes(), val.as_bytes(), 0, false);
                regions.append(&payload).unwrap();
            }
            regions.sync().unwrap();
        }

        // 第二次打开：验证恢复
        let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
        let recovered = regions.recovery_scan().unwrap();
        assert_eq!(recovered.len(), 5);

        let metas = regions.metas();
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].record_count, 5);
        assert_eq!(metas[0].state, RegionState::Open);
    }

    #[test]
    fn test_region_manager_recover_json_field_zone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fieldzone.pksdb");

        {
            let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
            let v1 = serde_json::json!({"age": 25, "score": 90.5}).to_string();
            let v2 = serde_json::json!({"age": 30, "score": 85.0}).to_string();
            let p1 = encode_insert_payload(1, b"user1", v1.as_bytes(), 0, false);
            let p2 = encode_insert_payload(1, b"user2", v2.as_bytes(), 0, false);
            regions.append(&p1).unwrap();
            regions.append(&p2).unwrap();
            regions.sync().unwrap();
        }

        let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
        let metas = regions.metas();
        assert_eq!(metas.len(), 1);
        let meta = &metas[0];
        assert_eq!(meta.record_count, 2);

        // field_zone 应包含 age 和 score 的范围
        assert!(meta.field_zone.may_match_field("age", 25.0, 30.0));
        assert!(!meta.field_zone.may_match_field("age", 31.0, 40.0));
        assert!(meta.field_zone.may_match_field("score", 85.0, 90.5));
        assert!(!meta.field_zone.may_match_field("score", 91.0, 100.0));
    }

    // ── read_zero_copy 测试 ─────────────────────────────────────────

    #[test]
    fn test_region_manager_read_zero_copy() {
        let regions = RegionManager::open_memory().unwrap();
        let payload = encode_insert_payload(1, b"zc_key", b"zc_val", 0, false);
        let ptr = regions.append(&payload).unwrap();

        let result = regions
            .read_zero_copy(ptr, payload.len(), |slice| {
                assert_eq!(slice, &payload[..]);
                slice.to_vec()
            })
            .unwrap();
        assert_eq!(result, payload);
    }

    // ── prefetch_at 测试 ────────────────────────────────────────────

    #[test]
    fn test_region_manager_prefetch_at_does_not_panic() {
        let regions = RegionManager::open_memory().unwrap();
        let payload = encode_insert_payload(1, b"pf", b"val", 0, false);
        let ptr = regions.append(&payload).unwrap();
        // prefetch 不应 panic
        regions.prefetch_at(ptr);
    }

    #[test]
    fn test_region_manager_prefetch_at_nonexistent_region() {
        let regions = RegionManager::open_memory().unwrap();
        // 对不存在的 region_id 做 prefetch，不应 panic
        let fake_ptr = pack_record_ptr(99, 0);
        regions.prefetch_at(fake_ptr);
    }

    // ── get_journal 测试 ────────────────────────────────────────────

    #[test]
    fn test_region_manager_get_journal_existing() {
        let regions = RegionManager::open_memory().unwrap();
        let journal = regions.get_journal(0);
        assert!(journal.is_some());
    }

    #[test]
    fn test_region_manager_get_journal_nonexistent() {
        let regions = RegionManager::open_memory().unwrap();
        let journal = regions.get_journal(99);
        assert!(journal.is_none());
    }

    // ── swap_file 测试 ──────────────────────────────────────────────

    #[test]
    fn test_region_manager_swap_file_resets_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("swap.pksdb");
        let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();

        // 写入旧数据
        let p1 = encode_insert_payload(1, b"k1", b"v1", 0, false);
        regions.append(&p1).unwrap();
        regions.sync().unwrap();

        // 准备替换文件
        let replacement_path = dir.path().join("replacement.pksdb");
        let replacement_regions =
            RegionManager::open(&replacement_path, SyncPolicy::OnFlush).unwrap();
        let p2 = encode_insert_payload(2, b"new_k", b"new_v", 0, false);
        replacement_regions.append(&p2).unwrap();
        replacement_regions.sync().unwrap();

        // swap_file 替换
        regions.swap_file(&replacement_path).unwrap();

        // recovery_scan 仍能读到替换后的数据
        let recovered = regions.recovery_scan().unwrap();
        assert_eq!(recovered.len(), 1);

        let metas = regions.metas();
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].id, 0);
        assert_eq!(metas[0].state, RegionState::Open);
        // swap_file 重置 metadata，record_count 从 0 开始
        assert_eq!(metas[0].record_count, 0);
        assert!(metas[0].file_size > 0);
    }

    // ── FieldRange::update 直接测试 ─────────────────────────────────

    #[test]
    fn test_field_range_update_from_none() {
        let mut fr = FieldRange::default();
        fr.update(42.0);
        assert_eq!(fr.min, Some(42.0));
        assert_eq!(fr.max, Some(42.0));
    }

    #[test]
    fn test_field_range_update_extends_range() {
        let mut fr = FieldRange {
            min: Some(10.0),
            max: Some(20.0),
        };
        fr.update(5.0);
        assert_eq!(fr.min, Some(5.0));
        assert_eq!(fr.max, Some(20.0));
        fr.update(25.0);
        assert_eq!(fr.min, Some(5.0));
        assert_eq!(fr.max, Some(25.0));
    }

    #[test]
    fn test_field_range_update_negative_values() {
        let mut fr = FieldRange::default();
        fr.update(-100.0);
        fr.update(50.0);
        fr.update(-200.0);
        assert_eq!(fr.min, Some(-200.0));
        assert_eq!(fr.max, Some(50.0));
    }

    // ── FieldZoneMap 多字段测试 ──────────────────────────────────────

    #[test]
    fn test_field_zone_map_update_multiple_fields() {
        let mut fzm = FieldZoneMap::default();
        fzm.update_from_value("age", &serde_json::json!(25));
        fzm.update_from_value("score", &serde_json::json!(95.5));
        fzm.update_from_value("age", &serde_json::json!(30));
        fzm.update_from_value("score", &serde_json::json!(80.0));

        assert!(fzm.may_match_field("age", 25.0, 30.0));
        assert!(!fzm.may_match_field("age", 0.0, 20.0));
        assert!(fzm.may_match_field("score", 80.0, 95.5));
        assert!(!fzm.may_match_field("score", 96.0, 100.0));
    }

    #[test]
    fn test_field_zone_map_empty_has_no_fields() {
        let fzm = FieldZoneMap::default();
        assert!(fzm.fields.is_empty());
    }

    // ── RegionMeta::new 测试 ────────────────────────────────────────

    #[test]
    fn test_region_meta_new_default() {
        let meta = RegionMeta::new(5, RegionState::Open, 1024);
        assert_eq!(meta.id, 5);
        assert_eq!(meta.state, RegionState::Open);
        assert_eq!(meta.record_count, 0);
        assert_eq!(meta.file_size, 1024);
        assert!(meta.key_zone.min_key.is_none());
        assert!(meta.key_zone.max_key.is_none());
        assert!(meta.field_zone.fields.is_empty());
        assert!(meta.sorted_indexes.is_empty());
    }

    #[test]
    fn test_region_meta_new_sealed() {
        let meta = RegionMeta::new(0, RegionState::Sealed, 0);
        assert_eq!(meta.state, RegionState::Sealed);
        assert_eq!(meta.file_size, 0);
    }

    // ── 空 Region 操作 ──────────────────────────────────────────────

    #[test]
    fn test_region_manager_empty_recovery_scan() {
        let regions = RegionManager::open_memory().unwrap();
        let recovered = regions.recovery_scan().unwrap();
        assert!(recovered.is_empty());
    }

    #[test]
    fn test_region_manager_empty_metas() {
        let regions = RegionManager::open_memory().unwrap();
        let metas = regions.metas();
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].record_count, 0);
        assert_eq!(metas[0].state, RegionState::Open);
        assert!(metas[0].key_zone.min_key.is_none());
    }

    // ── 大量数据写入压力测试 ────────────────────────────────────────

    #[test]
    fn test_region_manager_many_appends() {
        let regions = RegionManager::open_memory().unwrap();
        let count = 500;
        for i in 0..count {
            let key = format!("stress_{:06}", i);
            let val = format!("value_{:06}", i);
            let payload =
                encode_insert_payload(1, key.as_bytes(), val.as_bytes(), 0, false);
            regions.append(&payload).unwrap();
        }
        regions.sync().unwrap();

        let recovered = regions.recovery_scan().unwrap();
        assert_eq!(recovered.len(), count);

        let metas = regions.metas();
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].record_count, count as u64);
    }

    #[test]
    fn test_region_manager_large_value_write() {
        let regions = RegionManager::open_memory().unwrap();
        let large_val = vec![0xCDu8; 256 * 1024]; // 256KB
        let payload = encode_insert_payload(1, b"large_key", &large_val, 0, false);
        let ptr = regions.append(&payload).unwrap();

        let read_data = regions.read_at(ptr, payload.len()).unwrap();
        assert_eq!(read_data, payload);
    }

    // ── 并发访问测试 ────────────────────────────────────────────────

    #[test]
    fn test_region_manager_concurrent_appends() {
        let regions = Arc::new(RegionManager::open_memory().unwrap());
        let mut handles = Vec::new();

        for t in 0..4 {
            let rm = Arc::clone(&regions);
            handles.push(std::thread::spawn(move || {
                for i in 0..50 {
                    let key = format!("c_t{}_k{}", t, i);
                    let val = format!("c_t{}_v{}", t, i);
                    let payload =
                        encode_insert_payload(1, key.as_bytes(), val.as_bytes(), 0, false);
                    rm.append(&payload).unwrap();
                }
            }));
        }

        for h in handles {
            h.join().unwrap();
        }

        regions.sync().unwrap();
        let recovered = regions.recovery_scan().unwrap();
        assert_eq!(recovered.len(), 200); // 4 threads * 50
    }

    // ── 多次写入读取一致性 ──────────────────────────────────────────

    #[test]
    fn test_region_manager_append_and_read_multiple() {
        let regions = RegionManager::open_memory().unwrap();
        let mut ptrs = Vec::new();

        for i in 0..20u32 {
            let key = format!("mr_{:04}", i);
            let val = format!("mv_{:04}", i);
            let payload = encode_insert_payload(
                i as u16 % 3,
                key.as_bytes(),
                val.as_bytes(),
                i as u64,
                false,
            );
            let ptr = regions.append(&payload).unwrap();
            ptrs.push((ptr, payload));
        }

        // 验证每条记录都能正确读回
        for (ptr, payload) in &ptrs {
            let read = regions.read_at(*ptr, payload.len()).unwrap();
            assert_eq!(read, *payload);
        }
    }

    // ── Remove 记录不更新 key_zone ──────────────────────────────────

    #[test]
    fn test_region_manager_remove_record_does_not_update_key_zone() {
        let regions = RegionManager::open_memory().unwrap();
        let insert = encode_insert_payload(1, b"aaa", b"v", 0, false);
        let insert2 = encode_insert_payload(1, b"zzz", b"v", 0, false);
        regions.append(&insert).unwrap();
        regions.append(&insert2).unwrap();

        let remove = encode_remove_payload(1, b"mmm");
        regions.append(&remove).unwrap();

        let metas = regions.metas();
        assert_eq!(metas[0].record_count, 3);
        // key_zone 只被 Insert 更新，Remove 不影响
        assert_eq!(metas[0].key_zone.min_key.as_deref(), Some(&b"aaa"[..]));
        assert_eq!(metas[0].key_zone.max_key.as_deref(), Some(&b"zzz"[..]));
    }

    // ── RegionState 相等性测试 ──────────────────────────────────────

    #[test]
    fn test_region_state_equality() {
        assert_eq!(RegionState::Open, RegionState::Open);
        assert_eq!(RegionState::Sealed, RegionState::Sealed);
        assert_ne!(RegionState::Open, RegionState::Sealed);
    }
}
