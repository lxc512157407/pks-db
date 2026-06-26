/// Region 鍒嗗尯绠＄悊灞?///
/// 绗竴鐗堢洰鏍囷細
/// - 鎶婂崟 journal 鎶借薄鎴愬 region journal
/// - 璁板綍鎸囬拡浠庛€屾枃浠跺亸绉汇€嶅崌绾т负銆宺egion_id + region 鍐呭亸绉汇€?/// - 涓哄悗缁?Zone Map / 瀛楁绱㈠紩 / sealed region 鎵撳熀纭€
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

/// 鍗曚釜鏁板€煎瓧娈电殑 Zone Map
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

    /// 鍒ゆ柇鏌ヨ鑼冨洿 [low, high] 鏄惁鍙兘涓庢湰 region 鏈変氦闆?    pub fn may_match(&self, low: f64, high: f64) -> bool {
        match (self.min, self.max) {
            (Some(rmin), Some(rmax)) => rmin <= high && rmax >= low,
            _ => true, // 鏃犵粺璁′俊鎭椂淇濆畧杩斿洖 true
        }
    }
}

/// 鎵€鏈夊瓧娈电殑 Zone Map 闆嗗悎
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

    /// 鍒ゆ柇鎸囧畾瀛楁鐨勮寖鍥存潯浠舵槸鍚﹀彲鑳藉懡涓湰 region
    pub fn may_match_field(&self, field: &str, low: f64, high: f64) -> bool {
        self.fields
            .get(field)
            .map_or(true, |range| range.may_match(low, high))
    }
}

/// 鎺掑簭绱㈠紩锛氭寜瀛楁鍊兼帓搴忕殑 (value, record_ptr) 鏁扮粍锛屾敮鎸佷簩鍒嗘煡鎵?#[derive(Debug, Clone, Default)]
pub struct SortedFieldIndex {
    /// 鎺掑簭鍚庣殑鏉＄洰锛?field_value_as_f64, record_ptr)
    pub entries: Vec<(f64, u64)>,
}

impl SortedFieldIndex {
    /// 浜屽垎鏌ユ壘鑼冨洿 [low, high) 鍐呯殑鎵€鏈?record_ptr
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
    /// 鎺掑簭绱㈠紩锛歱er-field 鎺掑簭鏁扮粍锛屽皝鍗版椂鏋勫缓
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
                    // 鏋勫缓瀛楁绾?Zone Map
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

    /// 闆舵嫹璐濊鍙栵細閫氳繃鍥炶皟璁块棶 mmap 鍒囩墖锛岄伩鍏?Vec<u8> 鍒嗛厤
    #[inline]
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

    /// 鑾峰彇鎸囧畾 region 鐨?Journal 寮曠敤锛堜緵鎵归噺鎵弿浣跨敤锛岄伩鍏?per-record RwLock锛?    #[inline]
    pub fn get_journal(&self, region_id: u16) -> Option<Arc<Journal>> {
        self.regions.read().get(&region_id).cloned()
    }

    /// 浠?record_ptr 瑙ｅ寘 region_id锛堜緵鎵归噺鎵弿浣跨敤锛?    #[inline]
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

        // 灏佸嵃鍓嶏細鏋勫缓鎺掑簭绱㈠紩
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

    /// 灏佸嵃鏃舵瀯寤烘帓搴忕储寮曪細鎵弿鎵€鏈夎褰曪紝鎸夊瓧娈靛€兼帓搴?    fn build_sorted_indexes(&self, region_id: u16, journal: &Journal) {
        use std::collections::HashMap;
        let mut field_values: HashMap<String, Vec<(f64, u64)>> = HashMap::new();

        // 鎵弿鎵€鏈夎褰曪紝鎻愬彇鏁板€煎瓧娈?        if let Ok(records) = journal.recovery_scan() {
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

        // 鎺掑簭姣忎釜瀛楁鐨勬潯鐩?        let mut sorted_indexes = HashMap::new();
        for (field, mut entries) in field_values {
            entries.sort_unstable_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            sorted_indexes.insert(field, SortedFieldIndex { entries });
        }

        // 鍐欏叆 RegionMeta
        if let Some(meta) = self.metas.write().get_mut(&region_id) {
            meta.sorted_indexes = sorted_indexes;
        }
    }

    /// 鍦ㄦ帓搴忕储寮曚笂鍋氫簩鍒嗚寖鍥存煡鎵撅紙灏佸嵃鍖哄煙涓撶敤锛?    pub fn find_range_sorted(&self, region_id: u16, field: &str, low: f64, high: f64) -> Option<Vec<u64>> {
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

    // 鈹€鈹€ pack/unpack 杈圭晫娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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
        // 褰?offset 鐨勯珮浣嶈璁剧疆鏃讹紝pack 浼氶€氳繃 & OFFSET_MASK 鎴柇
        let big_offset = OFFSET_MASK + 1; // 绗?49 浣嶈璁剧疆
        let ptr = pack_record_ptr(0, big_offset);
        let (rid, off) = unpack_record_ptr(ptr);
        assert_eq!(rid, 0); // region_id 涓嶅彈褰卞搷锛宱ffset 琚埅鏂?        assert_eq!(off, 0); // OFFSET_MASK + 1 琚埅鏂负 0
    }

    #[test]
    fn test_unpack_record_ptr_all_bits_set() {
        let ptr: u64 = 0xFFFF_FFFF_FFFF_FFFF;
        let (rid, off) = unpack_record_ptr(ptr);
        assert_eq!(rid, 0xFFFF);
        assert_eq!(off, OFFSET_MASK); // 浣?48 浣嶅叏 1
    }

    #[test]
    fn test_pack_unpack_roundtrip_max_values() {
        let ptr = pack_record_ptr(u16::MAX, OFFSET_MASK);
        let (rid, off) = unpack_record_ptr(ptr);
        assert_eq!(rid, u16::MAX);
        assert_eq!(off, OFFSET_MASK);
    }

    // 鈹€鈹€ KeyZoneMap 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€ FieldRange::may_match 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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
        // 鏃犵粺璁′俊鎭椂淇濆畧杩斿洖 true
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

    // 鈹€鈹€ FieldZoneMap 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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
        // 瀛楁涓嶅瓨鍦ㄦ椂淇濆畧杩斿洖 true
        assert!(fzm.may_match_field("nonexistent", 0.0, 100.0));
    }

    #[test]
    fn test_field_zone_map_may_match_field_non_numeric() {
        let mut fzm = FieldZoneMap::default();
        fzm.update_from_value("name", &serde_json::json!("alice"));
        // 瀛楃涓插€间笉鏇存柊鏁板€煎瓧娈碉紝鎵€浠ュ瓧娈典笉瀛樺湪
        assert!(fzm.may_match_field("name", 0.0, 100.0));
    }

    // 鈹€鈹€ SortedFieldIndex::find_range 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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
        // [low=3, high=8) 搴旇繑鍥?3.0 鍜?5.0 鍜?7.0 瀵瑰簲鐨?ptr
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
        // find_range 浣跨敤 [low, high) 鍗婂紑鍖洪棿
        let idx = SortedFieldIndex {
            entries: vec![(1.0, 10), (2.0, 20), (3.0, 30)],
        };
        // low=2.0 鈫?涓嶅寘鍚?1.0锛屽寘鍚?2.0
        let result = idx.find_range(2.0, 4.0);
        assert_eq!(result, vec![20, 30]);
    }

    #[test]
    fn test_sorted_field_index_find_range_high_exclusive() {
        let idx = SortedFieldIndex {
            entries: vec![(1.0, 10), (2.0, 20), (3.0, 30)],
        };
        // high=2.0 鈫?涓嶅寘鍚?2.0锛堜弗鏍?< high锛?        let result = idx.find_range(0.0, 2.0);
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

    // 鈹€鈹€ RegionManager::open_memory 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€ RegionManager 鎵归噺杩藉姞娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_region_manager_append_batch() {
        let regions = RegionManager::open_memory().unwrap();
        let p1 = encode_insert_payload(1, b"k1", b"v1", 0, false);
        let p2 = encode_insert_payload(1, b"k2", b"v2", 0, false);
        let p3 = encode_insert_payload(2, b"k3", b"v3", 100, false);

        let result = regions.append_batch(&[&p1, &p2, &p3]).unwrap();
        assert_eq!(result.offsets.len(), 3);

        // 姣忎釜 ptr 鐨?region_id 閮藉簲涓?0
        for ptr in &result.offsets {
            let (rid, _) = unpack_record_ptr(*ptr);
            assert_eq!(rid, 0);
        }

        // sync 鍚?recovery_scan 搴旇兘鎭㈠鍏ㄩ儴 3 鏉?        regions.sync().unwrap();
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

    // 鈹€鈹€ RegionManager::sync 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_region_manager_sync_empty() {
        let regions = RegionManager::open_memory().unwrap();
        // 绌?region sync 涓嶅簲 panic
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

    // 鈹€鈹€ RegionManager::metas 澶氭杩藉姞娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

        // key zone 搴旇拷韪?min/max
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

    // 鈹€鈹€ RegionManager 鏂囦欢妯″紡娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€ region_id_of 杈呭姪鍑芥暟娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€ Region 鎸佷箙鍖栦笌鎭㈠ 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_region_manager_reopen_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("persist.pksdb");

        // 绗竴娆℃墦寮€锛氬啓鍏?5 鏉¤褰?        {
            let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
            for i in 0..5u32 {
                let key = format!("pk_{:04}", i);
                let val = format!("pv_{:04}", i);
                let payload = encode_insert_payload(1, key.as_bytes(), val.as_bytes(), 0, false);
                regions.append(&payload).unwrap();
            }
            regions.sync().unwrap();
        }

        // 绗簩娆℃墦寮€锛氶獙璇佹仮澶?        let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();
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

        // field_zone 搴斿寘鍚?age 鍜?score 鐨勮寖鍥?        assert!(meta.field_zone.may_match_field("age", 25.0, 30.0));
        assert!(!meta.field_zone.may_match_field("age", 31.0, 40.0));
        assert!(meta.field_zone.may_match_field("score", 85.0, 90.5));
        assert!(!meta.field_zone.may_match_field("score", 91.0, 100.0));
    }

    // 鈹€鈹€ read_zero_copy 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€ prefetch_at 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_region_manager_prefetch_at_does_not_panic() {
        let regions = RegionManager::open_memory().unwrap();
        let payload = encode_insert_payload(1, b"pf", b"val", 0, false);
        let ptr = regions.append(&payload).unwrap();
        // prefetch 涓嶅簲 panic
        regions.prefetch_at(ptr);
    }

    #[test]
    fn test_region_manager_prefetch_at_nonexistent_region() {
        let regions = RegionManager::open_memory().unwrap();
        // 瀵逛笉瀛樺湪鐨?region_id 鍋?prefetch锛屼笉搴?panic
        let fake_ptr = pack_record_ptr(99, 0);
        regions.prefetch_at(fake_ptr);
    }

    // 鈹€鈹€ get_journal 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€ swap_file 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_region_manager_swap_file_resets_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("swap.pksdb");
        let regions = RegionManager::open(&path, SyncPolicy::OnFlush).unwrap();

        // 鍐欏叆鏃ф暟鎹?        let p1 = encode_insert_payload(1, b"k1", b"v1", 0, false);
        regions.append(&p1).unwrap();
        regions.sync().unwrap();

        // 鍑嗗鏇挎崲鏂囦欢
        let replacement_path = dir.path().join("replacement.pksdb");
        let replacement_regions =
            RegionManager::open(&replacement_path, SyncPolicy::OnFlush).unwrap();
        let p2 = encode_insert_payload(2, b"new_k", b"new_v", 0, false);
        replacement_regions.append(&p2).unwrap();
        replacement_regions.sync().unwrap();

        // swap_file 鏇挎崲
        regions.swap_file(&replacement_path).unwrap();

        // recovery_scan 浠嶈兘璇诲埌鏇挎崲鍚庣殑鏁版嵁
        let recovered = regions.recovery_scan().unwrap();
        assert_eq!(recovered.len(), 1);

        let metas = regions.metas();
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].id, 0);
        assert_eq!(metas[0].state, RegionState::Open);
        // swap_file 閲嶇疆 metadata锛宺ecord_count 浠?0 寮€濮?        assert_eq!(metas[0].record_count, 0);
        assert!(metas[0].file_size > 0);
    }

    // 鈹€鈹€ FieldRange::update 鐩存帴娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€ FieldZoneMap 澶氬瓧娈垫祴璇?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€ RegionMeta::new 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€ 绌?Region 鎿嶄綔 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€ 澶ч噺鏁版嵁鍐欏叆鍘嬪姏娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€ 骞跺彂璁块棶娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€ 澶氭鍐欏叆璇诲彇涓€鑷存€?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

        // 楠岃瘉姣忔潯璁板綍閮借兘姝ｇ‘璇诲洖
        for (ptr, payload) in &ptrs {
            let read = regions.read_at(*ptr, payload.len()).unwrap();
            assert_eq!(read, *payload);
        }
    }

    // 鈹€鈹€ Remove 璁板綍涓嶆洿鏂?key_zone 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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
        // key_zone 鍙 Insert 鏇存柊锛孯emove 涓嶅奖鍝?        assert_eq!(metas[0].key_zone.min_key.as_deref(), Some(&b"aaa"[..]));
        assert_eq!(metas[0].key_zone.max_key.as_deref(), Some(&b"zzz"[..]));
    }

    // 鈹€鈹€ RegionState 鐩哥瓑鎬ф祴璇?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_region_state_equality() {
        assert_eq!(RegionState::Open, RegionState::Open);
        assert_eq!(RegionState::Sealed, RegionState::Sealed);
        assert_ne!(RegionState::Open, RegionState::Sealed);
    }
}
