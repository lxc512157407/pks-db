/// 鍏ㄥ眬浜岀骇绱㈠紩 鈥?v0.4 涓夊眰杩囨护涔嬬涓夊眰
///
/// 璺?Region 鐨勭瓑鍊?+ 鑼冨洿鏌ヨ鍔犻€燂細
/// - HashMap 绱㈠紩锛氱瓑鍊兼煡璇?O(1)
/// - BTreeMap 绱㈠紩锛氳寖鍥存煡璇?O(log n + k)
///
/// 璁捐瑕佺偣锛?/// - 姣忎釜 Sealed Region 灏佸嵃鏃跺閲忔瀯寤?/// - record_ptr 缂栫爜 (region_id, offset)锛屾敮鎸侀浂鎷疯礉瀹氫綅
/// - 绾?Rust锛屾棤澶栭儴渚濊禆
use std::collections::{BTreeMap, HashMap};

/// 64 浣嶈褰曟寚閽堬紝缂栫爜 region_id (楂?16 浣? + offset (浣?48 浣?
pub type RecordPtr = u64;

/// 绛夊€肩储寮? field_name 鈫?value 鈫?[record_ptr, ...]
/// 閫傜敤浜?`{"status": "active"}` 杩欑被绮剧‘鍖归厤鏌ヨ
#[derive(Debug, Clone)]
pub struct EqualityIndex {
    /// field_name 鈫?(value 鈫?record_ptrs)
    index: HashMap<String, HashMap<String, Vec<RecordPtr>>>,
}

impl EqualityIndex {
    pub fn new() -> Self {
        Self {
            index: HashMap::new(),
        }
    }

    /// 鎻掑叆涓€鏉＄储寮曡褰?    pub fn insert(&mut self, field: &str, value: &str, record_ptr: RecordPtr) {
        self.index
            .entry(field.to_string())
            .or_default()
            .entry(value.to_string())
            .or_default()
            .push(record_ptr);
    }

    /// 绛夊€兼煡璇? field = value 鈫?鍖归厤鐨?record_ptr 鍒楄〃
    pub fn lookup(&self, field: &str, value: &str) -> &[RecordPtr] {
        self.index
            .get(field)
            .and_then(|m| m.get(value))
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// 妫€鏌ユ煇瀛楁鏄惁鏈夌储寮?    pub fn has_field(&self, field: &str) -> bool {
        self.index.contains_key(field)
    }

    /// 鎵€鏈夊凡绱㈠紩瀛楁鍚?    pub fn fields(&self) -> Vec<&str> {
        self.index.keys().map(|s| s.as_str()).collect()
    }

    /// 鍒犻櫎鎸囧畾 region 鐨勬墍鏈夎褰曪紙GC 鏃朵娇鐢級
    pub fn remove_region(&mut self, region_id: u16) {
        for field_map in self.index.values_mut() {
            for ptrs in field_map.values_mut() {
                ptrs.retain(|ptr| (*ptr >> 48) as u16 != region_id);
            }
            // 娓呯悊绌烘潯鐩?            field_map.retain(|_, ptrs| !ptrs.is_empty());
        }
    }

    /// 鏉＄洰鎬绘暟锛堟墍鏈夊瓧娈点€佹墍鏈夊€肩殑 record_ptr 鎬绘暟锛?    pub fn total_entries(&self) -> usize {
        self.index
            .values()
            .map(|m| m.values().map(|v| v.len()).sum::<usize>())
            .sum()
    }
}

impl Default for EqualityIndex {
    fn default() -> Self {
        Self::new()
    }
}

/// 鑼冨洿绱㈠紩: field_name 鈫?BTreeMap<sortable_value, [record_ptr, ...]>
/// 閫傜敤浜?`{"age": {"$gte": 18, "$lte": 65}}` 杩欑被鑼冨洿鏌ヨ
///
/// 鍊间互 f64 鎺掑簭閿瓨鍌紝鏀寔鏁板€煎瓧娈电殑鑼冨洿鏌ヨ銆?#[derive(Debug, Clone)]
pub struct RangeIndex {
    /// field_name 鈫?BTreeMap<sort_key, record_ptrs>
    index: HashMap<String, BTreeMap<OrderedFloat, Vec<RecordPtr>>>,
}

/// 鍙帓搴忕殑 f64 鍖呰锛圢aN 瑙嗕负鏈€灏忓€硷級
#[derive(Debug, Clone, Copy)]
pub struct OrderedFloat(pub f64);

impl PartialEq for OrderedFloat {
    fn eq(&self, other: &Self) -> bool {
        match (self.0.is_nan(), other.0.is_nan()) {
            (true, true) => true,   // NaN == NaN
            (true, false) => false, // NaN != normal
            (false, true) => false, // normal != NaN
            _ => self.0 == other.0, // IEEE 754 comparison
        }
    }
}

impl Eq for OrderedFloat {}

impl PartialOrd for OrderedFloat {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrderedFloat {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self.0.is_nan(), other.0.is_nan()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Less, // NaN < any normal
            (false, true) => std::cmp::Ordering::Greater,
            _ => self.0.partial_cmp(&other.0).unwrap_or(std::cmp::Ordering::Equal),
        }
    }
}

impl RangeIndex {
    pub fn new() -> Self {
        Self {
            index: HashMap::new(),
        }
    }

    /// 鎻掑叆涓€鏉＄储寮曡褰曪紙鏁板€煎瓧娈碉級
    pub fn insert(&mut self, field: &str, sort_key: f64, record_ptr: RecordPtr) {
        self.index
            .entry(field.to_string())
            .or_default()
            .entry(OrderedFloat(sort_key))
            .or_default()
            .push(record_ptr);
    }

    /// 鑼冨洿鏌ヨ: field 鈭?[low, high] 鈫?鍖归厤鐨?record_ptr 鍒楄〃
    pub fn lookup_range(&self, field: &str, low: f64, high: f64) -> Vec<RecordPtr> {
        let Some(btree) = self.index.get(field) else {
            return vec![];
        };

        let mut result = Vec::new();
        for (_key, ptrs) in btree.range(OrderedFloat(low)..=OrderedFloat(high)) {
            result.extend_from_slice(ptrs);
        }
        result
    }

    /// 澶т簬鏌ヨ: field > value
    pub fn lookup_gt(&self, field: &str, value: f64) -> Vec<RecordPtr> {
        let Some(btree) = self.index.get(field) else {
            return vec![];
        };

        let mut result = Vec::new();
        // BTreeMap 鐨?range 鏄棴鍖洪棿锛岄渶瑕佹帓闄ょ瓑浜庣殑鎯呭喌
        for (key, ptrs) in btree.range(OrderedFloat(value)..) {
            if key.0 > value {
                result.extend_from_slice(ptrs);
            }
        }
        result
    }

    /// 澶т簬绛変簬鏌ヨ: field >= value
    pub fn lookup_gte(&self, field: &str, value: f64) -> Vec<RecordPtr> {
        let Some(btree) = self.index.get(field) else {
            return vec![];
        };

        let mut result = Vec::new();
        for (_key, ptrs) in btree.range(OrderedFloat(value)..) {
            result.extend_from_slice(ptrs);
        }
        result
    }

    /// 灏忎簬鏌ヨ: field < value
    pub fn lookup_lt(&self, field: &str, value: f64) -> Vec<RecordPtr> {
        let Some(btree) = self.index.get(field) else {
            return vec![];
        };

        let mut result = Vec::new();
        for (_key, ptrs) in btree.range(..OrderedFloat(value)) {
            result.extend_from_slice(ptrs);
        }
        result
    }

    /// 灏忎簬绛変簬鏌ヨ: field <= value
    pub fn lookup_lte(&self, field: &str, value: f64) -> Vec<RecordPtr> {
        let Some(btree) = self.index.get(field) else {
            return vec![];
        };

        let mut result = Vec::new();
        for (_key, ptrs) in btree.range(..=OrderedFloat(value)) {
            result.extend_from_slice(ptrs);
        }
        result
    }

    /// 妫€鏌ユ煇瀛楁鏄惁鏈夌储寮?    pub fn has_field(&self, field: &str) -> bool {
        self.index.contains_key(field)
    }

    /// 鎵€鏈夊凡绱㈠紩瀛楁鍚?    pub fn fields(&self) -> Vec<&str> {
        self.index.keys().map(|s| s.as_str()).collect()
    }

    /// 鍒犻櫎鎸囧畾 region 鐨勬墍鏈夎褰曪紙GC 鏃朵娇鐢級
    pub fn remove_region(&mut self, region_id: u16) {
        for btree in self.index.values_mut() {
            for ptrs in btree.values_mut() {
                ptrs.retain(|ptr| (*ptr >> 48) as u16 != region_id);
            }
            // 娓呯悊绌烘潯鐩?            btree.retain(|_, ptrs| !ptrs.is_empty());
        }
    }

    /// 鏉＄洰鎬绘暟
    pub fn total_entries(&self) -> usize {
        self.index
            .values()
            .map(|btree| btree.values().map(|v| v.len()).sum::<usize>())
            .sum()
    }
}

impl Default for RangeIndex {
    fn default() -> Self {
        Self::new()
    }
}

/// 鍏ㄥ眬浜岀骇绱㈠紩锛氱粍鍚堢瓑鍊肩储寮?+ 鑼冨洿绱㈠紩
///
/// 鏌ヨ璺敱锛?/// - 绛夊€兼潯浠?鈫?EqualityIndex O(1)
/// - 鑼冨洿鏉′欢 鈫?RangeIndex O(log n + k)
/// - 涓よ€呬氦闆?鈫?鏈€缁堢粨鏋?#[derive(Debug, Clone)]
pub struct GlobalSecondaryIndex {
    /// 绛夊€肩储寮曪紙瀛楃涓?+ 鏁板€肩簿纭尮閰嶏級
    pub equality: EqualityIndex,
    /// 鑼冨洿绱㈠紩锛堟暟鍊艰寖鍥存煡璇級
    pub range: RangeIndex,
}

impl GlobalSecondaryIndex {
    pub fn new() -> Self {
        Self {
            equality: EqualityIndex::new(),
            range: RangeIndex::new(),
        }
    }

    /// 浠?Seal Region 鐨勮褰曟壒閲忔瀯寤虹储寮?    /// `records`: [(field_name, value_as_string, numeric_value_opt, record_ptr), ...]
    pub fn build_from_records(
        &mut self,
        records: impl IntoIterator<Item = (String, String, Option<f64>, RecordPtr)>,
    ) {
        for (field, str_val, num_val, ptr) in records {
            // 绛夊€肩储寮曪細鎵€鏈夊瓧娈甸兘鍔犲叆
            self.equality.insert(&field, &str_val, ptr);

            // 鑼冨洿绱㈠紩锛氬彧鏈夋暟鍊煎瓧娈靛姞鍏?            if let Some(n) = num_val {
                self.range.insert(&field, n, ptr);
            }
        }
    }

    /// 鍒犻櫎鎸囧畾 region 鐨勬墍鏈夌储寮曟潯鐩紙GC 鏃朵娇鐢級
    pub fn remove_region(&mut self, region_id: u16) {
        self.equality.remove_region(region_id);
        self.range.remove_region(region_id);
    }

    /// 鎬绘潯鐩暟
    pub fn total_entries(&self) -> usize {
        self.equality.total_entries() + self.range.total_entries()
    }

    /// 鍐呭瓨鍗犵敤浼扮畻锛堝瓧鑺傦級
    pub fn memory_usage(&self) -> usize {
        // 姣忔潯 entry 鈮?8 bytes (RecordPtr) + key overhead
        self.total_entries() * (8 + 32) // 绮椾及
    }
}

impl Default for GlobalSecondaryIndex {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "secondary_index_tests.rs"]
mod secondary_index_tests;
