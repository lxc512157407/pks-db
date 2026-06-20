/// 瀛楁绱㈠紩妯″潡
///
/// 鍩轰簬 Posting List 鐨勭瓑鍊兼煡璇㈢储寮曪紙鍚庣画鍙浛鎹负 Roaring Bitmap锛?///
/// 璁捐锛?/// - field_name 鈫?FieldPostingIndex
/// - FieldPostingIndex 鍐呴儴锛歠ield_value 鈫?HashSet<record_ptr>
/// - 鏀寔 AND / OR / NOT 鐨勯泦鍚堜氦骞跺樊
/// - 浠呭 indexed 瀛楁鏋勫缓
///
/// 瀵规帴璺緞锛?/// - 鍐欏叆鏃讹細insert() 鏇存柊绱㈠紩锛圓ctive Region锛?/// - 鍒犻櫎鏃讹細remove() 浠庣储寮曠Щ闄?/// - 鏌ヨ鏃讹細query_eq() / query_and() / query_or() / query_not()
/// - compact 鍚庯細clear() + rebuild_from_records() 閲嶅缓
use std::collections::{HashMap, HashSet};

/// 鍗曚釜瀛楁鐨?posting list 绱㈠紩
///
/// field_value (瑙勮寖鍖栦负 String) 鈫?鍖呭惈璇ュ€肩殑 record_ptr 闆嗗悎
#[derive(Debug, Clone, Default)]
pub struct FieldPostingIndex {
    postings: HashMap<String, HashSet<u64>>,
}

impl FieldPostingIndex {
    /// 鎻掑叆涓€鏉¤褰曞埌绱㈠紩
    pub fn insert(&mut self, field_value: &str, record_ptr: u64) {
        self.postings
            .entry(field_value.to_string())
            .or_default()
            .insert(record_ptr);
    }

    /// 浠庣储寮曚腑绉婚櫎涓€鏉¤褰?    pub fn remove(&mut self, field_value: &str, record_ptr: u64) {
        if let Some(set) = self.postings.get_mut(field_value) {
            set.remove(&record_ptr);
            if set.is_empty() {
                self.postings.remove(field_value);
            }
        }
    }

    /// 绛夊€兼煡璇細杩斿洖鍖归厤鎸囧畾瀛楁鍊肩殑鎵€鏈?record_ptr
    pub fn query_eq(&self, field_value: &str) -> HashSet<u64> {
        self.postings
            .get(field_value)
            .cloned()
            .unwrap_or_default()
    }

    /// 杩斿洖璇ュ瓧娈垫墍鏈夊彲鑳界殑鍊?    pub fn values(&self) -> Vec<String> {
        self.postings.keys().cloned().collect()
    }

    /// 鎬昏褰曟暟锛堝幓閲嶅悗鐨?record_ptr 鏁帮級
    pub fn len(&self) -> usize {
        self.postings.values().map(|s| s.len()).sum()
    }

    /// 鏄惁涓虹┖
    pub fn is_empty(&self) -> bool {
        self.postings.is_empty()
    }

    /// 娓呯┖绱㈠紩
    pub fn clear(&mut self) {
        self.postings.clear();
    }
}

/// 澶氬瓧娈电储寮曠鐞嗗櫒
///
/// field_name 鈫?FieldPostingIndex
#[derive(Debug, Clone, Default)]
pub struct FieldIndexManager {
    indexes: HashMap<String, FieldPostingIndex>,
    /// 鍝簺瀛楁闇€瑕佸缓绱㈠紩
    indexed_fields: HashSet<String>,
}

impl FieldIndexManager {
    /// 鍒涘缓鏂扮殑瀛楁绱㈠紩绠＄悊鍣?    pub fn new(indexed_fields: &[String]) -> Self {
        Self {
            indexes: HashMap::new(),
            indexed_fields: indexed_fields.iter().cloned().collect(),
        }
    }
}

/// bincode 1.3 娴佸紡璇诲彇娓告爣锛岀敤浜庤烦杩囬潪绱㈠紩瀛楁
struct BincodeCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BincodeCursor<'a> {
    #[inline]
    fn read_u64(&mut self) -> Option<u64> {
        if self.pos + 8 > self.data.len() { return None; }
        let bytes = &self.data[self.pos..self.pos + 8];
        self.pos += 8;
        Some(u64::from_le_bytes(bytes.try_into().unwrap()))
    }

    #[inline]
    fn read_u32(&mut self) -> Option<u32> {
        if self.pos + 4 > self.data.len() { return None; }
        let bytes = &self.data[self.pos..self.pos + 4];
        self.pos += 4;
        Some(u32::from_le_bytes(bytes.try_into().unwrap()))
    }

    #[inline]
    fn read_u8(&mut self) -> Option<u8> {
        if self.pos >= self.data.len() { return None; }
        let b = self.data[self.pos];
        self.pos += 1;
        Some(b)
    }

    #[inline]
    fn read_f64(&mut self) -> Option<f64> {
        if self.pos + 8 > self.data.len() { return None; }
        let bytes = &self.data[self.pos..self.pos + 8];
        self.pos += 8;
        Some(f64::from_le_bytes(bytes.try_into().unwrap()))
    }

    fn read_string(&mut self) -> Option<String> {
        let len = self.read_u64()? as usize;
        if self.pos + len > self.data.len() { return None; }
        let s = std::str::from_utf8(&self.data[self.pos..self.pos + len]).ok()?;
        self.pos += len;
        Some(s.to_string())
    }

    /// 璺宠繃涓€涓?BincodeValue 鐨勫瓧鑺傦紙涓嶅垎閰嶏級
    fn skip_bincode_value(&mut self) -> bool {
        let Some(variant) = self.read_u32() else { return false; };
        match variant {
            0 => true, // Null
            1 => { self.read_u8().is_some() } // Bool (1 byte)
            2 => { self.pos += 8; self.pos <= self.data.len() } // I64
            3 => { self.pos += 8; self.pos <= self.data.len() } // U64
            4 => { self.pos += 8; self.pos <= self.data.len() } // F64
            5 => { // String
                let Some(len) = self.read_u64() else { return false; };
                self.pos += len as usize;
                self.pos <= self.data.len()
            }
            6 => { // Array
                let Some(len) = self.read_u64() else { return false; };
                for _ in 0..len {
                    if !self.skip_bincode_value() { return false; }
                }
                true
            }
            7 => { // Object
                let Some(len) = self.read_u64() else { return false; };
                for _ in 0..len {
                    // skip key String
                    let Some(klen) = self.read_u64() else { return false; };
                    self.pos += klen as usize;
                    if self.pos > self.data.len() { return false; }
                    // skip value BincodeValue
                    if !self.skip_bincode_value() { return false; }
                }
                true
            }
            _ => false,
        }
    }

    /// 璇诲彇涓€涓?BincodeValue 骞剁洿鎺ヨ浆涓鸿鑼冨寲瀛楃涓诧紙涓嶅垎閰嶄腑闂?BincodeValue锛?    fn read_bincode_value_as_string(&mut self) -> Option<String> {
        let variant = self.read_u32()?;
        match variant {
            0 => Some("null".to_string()),
            1 => Some(if self.read_u8()? != 0 { "true" } else { "false" }.to_string()),
            2 => {
                if self.pos + 8 > self.data.len() { return None; }
                let v = i64::from_le_bytes(self.data[self.pos..self.pos+8].try_into().unwrap());
                self.pos += 8;
                Some(v.to_string())
            }
            3 => {
                if self.pos + 8 > self.data.len() { return None; }
                let v = u64::from_le_bytes(self.data[self.pos..self.pos+8].try_into().unwrap());
                self.pos += 8;
                Some(v.to_string())
            }
            4 => {
                let f = self.read_f64()?;
                Some(format!("{:.15}", f).trim_end_matches('0').trim_end_matches('.').to_string())
            }
            5 => self.read_string(),
            6 | 7 => {
                // Array/Object 鈫?璺宠繃骞惰繑鍥?"null"
                if !self.skip_bincode_value_rest(variant) { return None; }
                Some("null".to_string())
            }
            _ => None,
        }
    }

    /// 璺宠繃 variant 宸茶鍙栧悗鐨勫墿浣欏瓧鑺傦紙variant tag 宸叉秷璐癸級
    fn skip_bincode_value_rest(&mut self, variant: u32) -> bool {
        match variant {
            0 => true,
            1 => { self.read_u8().is_some() }
            2 | 3 | 4 => { self.pos += 8; self.pos <= self.data.len() }
            5 => {
                let Some(len) = self.read_u64() else { return false; };
                self.pos += len as usize;
                self.pos <= self.data.len()
            }
            6 => {
                let Some(len) = self.read_u64() else { return false; };
                for _ in 0..len {
                    if !self.skip_bincode_value() { return false; }
                }
                true
            }
            7 => {
                let Some(len) = self.read_u64() else { return false; };
                for _ in 0..len {
                    let Some(klen) = self.read_u64() else { return false; };
                    self.pos += klen as usize;
                    if self.pos > self.data.len() { return false; }
                    if !self.skip_bincode_value() { return false; }
                }
                true
            }
            _ => false,
        }
    }
}

impl FieldIndexManager {
    /// 鎻掑叆涓€鏉¤褰曞埌鎵€鏈?indexed 瀛楁绱㈠紩
    ///
    /// bincode 璺緞锛氭祦寮忔壂鎻忥紝鍙弽搴忓垪鍖?indexed 瀛楁锛岃烦杩囬潪绱㈠紩瀛楁鐨勫€煎瓧鑺?    /// JSON 璺緞锛氱洿鎺ユ煡鎵?indexed 瀛楁鑰岄潪閬嶅巻鍏ㄩ儴
    pub fn insert_record(&mut self, value_json: &[u8], record_ptr: u64) {
        if value_json.is_empty() || self.indexed_fields.is_empty() {
            return;
        }

        if value_json[0] == 1 {
            // bincode 鏍煎紡锛氭祦寮忔壂鎻忥紝璺宠繃闈炵储寮曞瓧娈?            let data = &value_json[1..];
            let mut cursor = BincodeCursor { data, pos: 0 };
            // 璺宠繃 key (i64, 8 bytes)
            if cursor.pos + 8 > data.len() { return; }
            cursor.pos += 8;
            // 璇诲彇 values Vec 闀垮害
            let Some(vec_len) = cursor.read_u64() else { return; };
            for _ in 0..vec_len {
                // 璇诲彇瀛楁鍚?                let Some(field_name) = cursor.read_string() else { return; };
                let is_indexed = self.indexed_fields.contains(&field_name);
                if is_indexed {
                    // 鍙嶅簭鍒楀寲 BincodeValue 骞惰鑼冨寲
                    let Some(normalized) = cursor.read_bincode_value_as_string() else { return; };
                    let index = self.indexes.entry(field_name).or_default();
                    index.insert(&normalized, record_ptr);
                } else {
                    // 璺宠繃 BincodeValue 瀛楄妭
                    if !cursor.skip_bincode_value() { return; }
                }
            }
        } else {
            // JSON 鏍煎紡锛氱洿鎺ユ煡鎵?indexed 瀛楁
            let Ok(value) = serde_json::from_slice::<serde_json::Value>(value_json) else {
                return;
            };
            let Some(obj) = value.as_object() else {
                return;
            };
            for field_name in &self.indexed_fields {
                if let Some(field_val) = obj.get(field_name.as_str()) {
                    let normalized = normalize_field_value(field_val);
                    let index = self.indexes.entry(field_name.clone()).or_default();
                    index.insert(&normalized, record_ptr);
                }
            }
        }
    }

    /// 浠庢墍鏈夊瓧娈电储寮曚腑绉婚櫎涓€鏉¤褰?    pub fn remove_record(&mut self, value_json: &[u8], record_ptr: u64) {
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(value_json) else {
            return;
        };
        let Some(obj) = value.as_object() else {
            return;
        };

        for (field_name, field_val) in obj {
            if !self.indexed_fields.contains(field_name) {
                continue;
            }
            let normalized = normalize_field_value(field_val);
            if let Some(index) = self.indexes.get_mut(field_name) {
                index.remove(&normalized, record_ptr);
            }
        }
    }

    /// 浠庢墍鏈夊瓧娈电储寮曚腑绉婚櫎涓€鏉¤褰曪紙浠呯煡閬?key锛屼笉鐭ラ亾 value 鏃讹級
    /// 闇€瑕侀亶鍘嗘墍鏈?posting list 鏌ユ壘鍖呭惈璇?record_ptr 鐨勬潯鐩?    pub fn remove_by_ptr(&mut self, record_ptr: u64) {
        for index in self.indexes.values_mut() {
            for set in index.postings.values_mut() {
                set.remove(&record_ptr);
            }
            // 娓呯悊绌?posting
            index.postings.retain(|_, set| !set.is_empty());
        }
    }

    /// 鍗曞瓧娈电瓑鍊兼煡璇?    pub fn query_eq(&self, field: &str, value: &serde_json::Value) -> HashSet<u64> {
        let normalized = normalize_field_value(value);
        self.indexes
            .get(field)
            .map(|idx| idx.query_eq(&normalized))
            .unwrap_or_default()
    }

    /// 澶氬瓧娈?AND 鏌ヨ锛氭墍鏈夋潯浠跺悓鏃舵弧瓒?    ///
    /// conditions: [(field_name, field_value)]
    pub fn query_and(&self, conditions: &[(&str, &serde_json::Value)]) -> HashSet<u64> {
        if conditions.is_empty() {
            return HashSet::new();
        }

        let mut result = self.query_eq(conditions[0].0, conditions[0].1);
        for (field, value) in &conditions[1..] {
            let matched = self.query_eq(field, value);
            result = result.intersection(&matched).cloned().collect();
            if result.is_empty() {
                return result;
            }
        }
        result
    }

    /// 澶氬瓧娈?OR 鏌ヨ锛氫换鎰忔潯浠舵弧瓒?    pub fn query_or(&self, conditions: &[(&str, &serde_json::Value)]) -> HashSet<u64> {
        let mut result = HashSet::new();
        for (field, value) in conditions {
            let matched = self.query_eq(field, value);
            result.extend(matched);
        }
        result
    }

    /// NOT 鏌ヨ锛氳繑鍥炰笉鍦ㄦ寚瀹氭潯浠朵腑鐨勬墍鏈?record_ptr
    ///
    /// all_ptrs: 褰撳墠 namespace 鐨勬墍鏈?record_ptr
    pub fn query_not(
        &self,
        field: &str,
        value: &serde_json::Value,
        all_ptrs: &HashSet<u64>,
    ) -> HashSet<u64> {
        let matched = self.query_eq(field, value);
        all_ptrs.difference(&matched).cloned().collect()
    }

    /// 娓呯┖鎵€鏈夌储寮?    pub fn clear(&mut self) {
        for index in self.indexes.values_mut() {
            index.clear();
        }
    }

    /// 鑾峰彇鎸囧畾瀛楁鐨勭储寮曪紙濡傛灉瀛樺湪锛?    pub fn get_field_index(&self, field: &str) -> Option<&FieldPostingIndex> {
        self.indexes.get(field)
    }

    /// 鏄惁鏈夋寚瀹氬瓧娈电殑绱㈠紩
    pub fn has_field_index(&self, field: &str) -> bool {
        self.indexed_fields.contains(field) && self.indexes.contains_key(field)
    }

    /// 鑾峰彇鎵€鏈夊凡绱㈠紩鐨勫瓧娈靛悕
    pub fn indexed_fields(&self) -> Vec<String> {
        self.indexed_fields.iter().cloned().collect()
    }

    /// 浠庤褰曞垪琛ㄩ噸寤烘墍鏈夌储寮?    ///
    /// records: [(payload, record_ptr)]
    pub fn rebuild_from_records(&mut self, records: &[(Vec<u8>, u64)]) {
        self.clear();
        for (payload, record_ptr) in records {
            self.insert_record(payload, *record_ptr);
        }
    }
}

/// 灏?JSON 鍊艰鑼冨寲涓虹储寮曠敤鐨勫瓧绗︿覆
///
/// 鏁板€肩粺涓€涓哄瓧绗︿覆琛ㄧず浠ユ敮鎸佺瓑鍊兼煡璇?/// 瀛楃涓茬洿鎺ヤ娇鐢?/// 甯冨皵鍊艰浆涓?"true" / "false"
/// null 杞负 "null"
/// 鍏朵粬绫诲瀷杞负 JSON 瀛楃涓?fn normalize_field_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => {
            // 缁熶竴鏁板€艰〃绀猴細娴偣鏁板幓鎺夊熬闅忛浂
            if n.is_f64() {
                let f = n.as_f64().unwrap();
                format!("{:.PRECISION$}", f, PRECISION = 15).trim_end_matches('0').trim_end_matches('.').to_string()
            } else {
                n.to_string()
            }
        }
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_field_posting_index_basic() {
        let mut idx = FieldPostingIndex::default();
        idx.insert("alice", 1);
        idx.insert("bob", 2);
        idx.insert("alice", 3);

        let result = idx.query_eq("alice");
        assert_eq!(result, HashSet::from([1, 3]));

        let result = idx.query_eq("bob");
        assert_eq!(result, HashSet::from([2]));

        let result = idx.query_eq("charlie");
        assert!(result.is_empty());
    }

    #[test]
    fn test_field_posting_index_remove() {
        let mut idx = FieldPostingIndex::default();
        idx.insert("alice", 1);
        idx.insert("alice", 2);
        idx.remove("alice", 1);

        let result = idx.query_eq("alice");
        assert_eq!(result, HashSet::from([2]));

        // 绉婚櫎鏈€鍚庝竴涓悗鏁翠釜 posting 琚竻鐞?        idx.remove("alice", 2);
        assert!(idx.query_eq("alice").is_empty());
    }

    #[test]
    fn test_field_index_manager_insert_and_query() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

        let row1 = json!({"status": "active", "city": "beijing", "age": 25});
        let row2 = json!({"status": "active", "city": "shanghai", "age": 30});
        let row3 = json!({"status": "inactive", "city": "beijing", "age": 35});

        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
        mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);
        mgr.insert_record(&serde_json::to_vec(&row3).unwrap(), 300);

        // 鏌ヨ status=active
        let result = mgr.query_eq("status", &json!("active"));
        assert_eq!(result, HashSet::from([100, 200]));

        // 鏌ヨ city=beijing
        let result = mgr.query_eq("city", &json!("beijing"));
        assert_eq!(result, HashSet::from([100, 300]));

        // age 瀛楁涓嶅湪 indexed 鍒楄〃涓?        let result = mgr.query_eq("age", &json!(25));
        assert!(result.is_empty());
    }

    #[test]
    fn test_field_index_and_query() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

        let row1 = json!({"status": "active", "city": "beijing"});
        let row2 = json!({"status": "active", "city": "shanghai"});
        let row3 = json!({"status": "inactive", "city": "beijing"});

        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
        mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);
        mgr.insert_record(&serde_json::to_vec(&row3).unwrap(), 300);

        // status=active AND city=beijing 鈫?鍙湁 record 100
        let result = mgr.query_and(&[("status", &json!("active")), ("city", &json!("beijing"))]);
        assert_eq!(result, HashSet::from([100]));
    }

    #[test]
    fn test_field_index_or_query() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

        let row1 = json!({"status": "active", "city": "beijing"});
        let row2 = json!({"status": "active", "city": "shanghai"});
        let row3 = json!({"status": "inactive", "city": "guangzhou"});

        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
        mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);
        mgr.insert_record(&serde_json::to_vec(&row3).unwrap(), 300);

        // city=beijing OR city=guangzhou
        let result = mgr.query_or(&[("city", &json!("beijing")), ("city", &json!("guangzhou"))]);
        assert_eq!(result, HashSet::from([100, 300]));
    }

    #[test]
    fn test_field_index_not_query() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        let row1 = json!({"status": "active"});
        let row2 = json!({"status": "active"});
        let row3 = json!({"status": "inactive"});

        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
        mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);
        mgr.insert_record(&serde_json::to_vec(&row3).unwrap(), 300);

        let all = HashSet::from([100, 200, 300]);
        let result = mgr.query_not("status", &json!("active"), &all);
        assert_eq!(result, HashSet::from([300]));
    }

    #[test]
    fn test_field_index_remove_by_ptr() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        let row1 = json!({"status": "active"});
        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 200);

        // 绉婚櫎 ptr=100
        mgr.remove_by_ptr(100);

        let result = mgr.query_eq("status", &json!("active"));
        assert_eq!(result, HashSet::from([200]));
    }

    #[test]
    fn test_field_index_rebuild() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        // 鍏堟彃鍏ヤ竴浜涙暟鎹?        let row1 = json!({"status": "active"});
        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);

        // 閲嶅缓
        let row2 = json!({"status": "inactive"});
        let records = vec![
            (serde_json::to_vec(&row1).unwrap(), 10u64),
            (serde_json::to_vec(&row2).unwrap(), 20u64),
        ];
        mgr.rebuild_from_records(&records);

        let result = mgr.query_eq("status", &json!("active"));
        assert_eq!(result, HashSet::from([10]));

        let result = mgr.query_eq("status", &json!("inactive"));
        assert_eq!(result, HashSet::from([20]));

        // 鏃ф暟鎹娓呴櫎
        let result = mgr.query_eq("status", &json!("active"));
        assert!(!result.contains(&100));
    }

    #[test]
    fn test_normalize_field_value() {
        assert_eq!(normalize_field_value(&json!("hello")), "hello");
        assert_eq!(normalize_field_value(&json!(42)), "42");
        assert_eq!(normalize_field_value(&json!(true)), "true");
        assert_eq!(normalize_field_value(&json!(null)), "null");
        // 娴偣鏁扮簿搴?        let norm = normalize_field_value(&json!(3.14));
        assert!(norm.starts_with("3.14"));
    }

    // ===== 1. FieldPostingIndex::values =====

    #[test]
    fn test_posting_index_values() {
        let mut idx = FieldPostingIndex::default();
        idx.insert("alice", 1);
        idx.insert("bob", 2);
        idx.insert("charlie", 3);
        idx.insert("alice", 4); // 閲嶅 key锛屼笉澧炲姞鏂?value

        let mut vals = idx.values();
        vals.sort();
        assert_eq!(vals, vec!["alice", "bob", "charlie"]);
    }

    // ===== 2. FieldPostingIndex::len =====

    #[test]
    fn test_posting_index_len() {
        let mut idx = FieldPostingIndex::default();
        assert_eq!(idx.len(), 0);

        idx.insert("a", 1);
        assert_eq!(idx.len(), 1);

        idx.insert("a", 2);
        assert_eq!(idx.len(), 2);

        idx.insert("b", 3);
        assert_eq!(idx.len(), 3);

        idx.remove("a", 1);
        assert_eq!(idx.len(), 2);

        idx.remove("a", 2);
        assert_eq!(idx.len(), 1);

        // 绉婚櫎涓嶅瓨鍦ㄧ殑 ptr 涓嶅奖鍝嶉暱搴?        idx.remove("a", 999);
        assert_eq!(idx.len(), 1);
    }

    // ===== 3. FieldPostingIndex::is_empty =====

    #[test]
    fn test_posting_index_is_empty() {
        let mut idx = FieldPostingIndex::default();
        assert!(idx.is_empty());

        idx.insert("x", 1);
        assert!(!idx.is_empty());

        idx.remove("x", 1);
        assert!(idx.is_empty());
    }

    // ===== 4. FieldPostingIndex::clear =====

    #[test]
    fn test_posting_index_clear() {
        let mut idx = FieldPostingIndex::default();
        idx.insert("a", 1);
        idx.insert("b", 2);
        idx.insert("c", 3);

        idx.clear();
        assert!(idx.is_empty());
        assert_eq!(idx.len(), 0);
        assert!(idx.values().is_empty());
        assert!(idx.query_eq("a").is_empty());
    }

    // ===== 5. FieldPostingIndex 閲嶅 ptr 骞傜瓑 =====

    #[test]
    fn test_posting_index_duplicate_ptr_idempotent() {
        let mut idx = FieldPostingIndex::default();
        idx.insert("alice", 42);
        idx.insert("alice", 42);
        idx.insert("alice", 42);

        assert_eq!(idx.len(), 1);
        assert_eq!(idx.query_eq("alice"), HashSet::from([42]));
    }

    // ===== 6. FieldIndexManager::has_field_index =====

    #[test]
    fn test_manager_has_field_index() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

        // 鏈彃鍏ユ暟鎹墠锛宨ndexed_fields 鍖呭惈浣?indexes 灏氭棤瀵瑰簲鏉＄洰
        // has_field_index 瑕佹眰 indexed_fields 鍖呭惈 AND indexes 鍖呭惈
        assert!(!mgr.has_field_index("status"));

        // 鎻掑叆鏁版嵁鍚?indexes 涓垱寤轰簡鏉＄洰
        let row = json!({"status": "active", "city": "beijing"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);
        assert!(mgr.has_field_index("status"));
        assert!(mgr.has_field_index("city"));

        // 闈炵储寮曞瓧娈?        assert!(!mgr.has_field_index("age"));
    }

    // ===== 7. FieldIndexManager::indexed_fields =====

    #[test]
    fn test_manager_indexed_fields() {
        let mgr = FieldIndexManager::new(&["a".into(), "b".into(), "c".into()]);
        let mut fields = mgr.indexed_fields();
        fields.sort();
        assert_eq!(fields, vec!["a", "b", "c"]);
    }

    // ===== 8. FieldIndexManager::get_field_index =====

    #[test]
    fn test_manager_get_field_index() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        // 鏈彃鍏ユ暟鎹?鈫?None
        assert!(mgr.get_field_index("status").is_none());

        // 鎻掑叆鏁版嵁鍚?鈫?Some
        let row = json!({"status": "active"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);
        assert!(mgr.get_field_index("status").is_some());

        // 闈炵储寮曞瓧娈?鈫?None
        assert!(mgr.get_field_index("age").is_none());
    }

    // ===== 9. FieldIndexManager::clear =====

    #[test]
    fn test_manager_clear() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

        let row1 = json!({"status": "active", "city": "beijing"});
        let row2 = json!({"status": "inactive", "city": "shanghai"});
        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
        mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);

        mgr.clear();

        // 鏌ヨ杩斿洖绌?        assert!(mgr.query_eq("status", &json!("active")).is_empty());
        assert!(mgr.query_eq("city", &json!("beijing")).is_empty());
        // indexed_fields 閰嶇疆浠嶄繚鐣?        assert!(!mgr.indexed_fields.is_empty());
    }

    // ===== 10. FieldIndexManager 绌?闈炲璞?JSON =====

    #[test]
    fn test_manager_insert_empty_json() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);
        // 绌哄瓧鑺備笉搴?panic
        mgr.insert_record(&[], 1);
        assert!(mgr.query_eq("status", &json!("active")).is_empty());
    }

    #[test]
    fn test_manager_insert_non_object_json() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);
        // JSON 鏁扮粍涓嶅簲 panic
        let arr = serde_json::to_vec(&json!([1, 2, 3])).unwrap();
        mgr.insert_record(&arr, 1);
        // JSON 瀛楃涓蹭笉搴?panic
        let s = serde_json::to_vec(&json!("just a string")).unwrap();
        mgr.insert_record(&s, 2);
        // JSON null 涓嶅簲 panic
        let n = serde_json::to_vec(&json!(null)).unwrap();
        mgr.insert_record(&n, 3);

        assert!(mgr.query_eq("status", &json!(1)).is_empty());
    }

    // ===== 11. normalize_field_value 杈圭晫鎯呭喌 =====

    #[test]
    fn test_normalize_field_value_edge_cases() {
        // 娴偣鏁?0.0
        assert_eq!(normalize_field_value(&json!(0.0)), "0");
        // 璐熸暟
        assert_eq!(normalize_field_value(&json!(-42)), "-42");
        assert_eq!(normalize_field_value(&json!(-3.14)), normalize_field_value(&json!(-3.14)));
        // 绌哄瓧绗︿覆
        assert_eq!(normalize_field_value(&json!("")), "");
        // 宓屽瀵硅薄 鈫?JSON 瀛楃涓?        let nested = normalize_field_value(&json!({"a": 1}));
        assert!(nested.contains("a"));
        // 鏁扮粍 鈫?JSON 瀛楃涓?        let arr = normalize_field_value(&json!([1, 2, 3]));
        assert!(arr.contains("1"));
    }

    // ===== 12. FieldIndexManager::remove_record =====

    #[test]
    fn test_manager_remove_record() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        let row1 = json!({"status": "active"});
        let row2 = json!({"status": "active"});
        let row3 = json!({"status": "inactive"});

        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
        mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);
        mgr.insert_record(&serde_json::to_vec(&row3).unwrap(), 300);

        // 绉婚櫎 record 100锛坰tatus=active锛?        mgr.remove_record(&serde_json::to_vec(&row1).unwrap(), 100);

        let result = mgr.query_eq("status", &json!("active"));
        assert_eq!(result, HashSet::from([200]));

        let result = mgr.query_eq("status", &json!("inactive"));
        assert_eq!(result, HashSet::from([300]));
    }

    // ===== 13. 澶氬瓧娈电储寮曞悓涓€璁板綍 =====

    #[test]
    fn test_manager_multiple_indexed_fields_same_record() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into(), "role".into()]);

        let row = json!({"status": "active", "city": "beijing", "role": "admin", "age": 25});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 42);

        // 姣忎釜绱㈠紩瀛楁閮借兘鐙珛鏌ヨ鍒?        assert_eq!(mgr.query_eq("status", &json!("active")), HashSet::from([42]));
        assert_eq!(mgr.query_eq("city", &json!("beijing")), HashSet::from([42]));
        assert_eq!(mgr.query_eq("role", &json!("admin")), HashSet::from([42]));

        // 闈炵储寮曞瓧娈垫煡涓嶅埌
        assert!(mgr.query_eq("age", &json!(25)).is_empty());

        // AND 璺ㄥ瓧娈垫煡璇?        let result = mgr.query_and(&[
            ("status", &json!("active")),
            ("city", &json!("beijing")),
            ("role", &json!("admin")),
        ]);
        assert_eq!(result, HashSet::from([42]));

        // AND 鏌ヨ鎺掗櫎涓嶅尮閰嶇殑
        let result = mgr.query_and(&[
            ("status", &json!("active")),
            ("city", &json!("shanghai")),
        ]);
        assert!(result.is_empty());
    }

    // ===== 14. 澶ч噺璁板綍 =====

    #[test]
    fn test_manager_large_number_of_records() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        let n = 1000u64;
        for i in 0..n {
            let status = if i % 2 == 0 { "even" } else { "odd" };
            let row = json!({"status": status});
            mgr.insert_record(&serde_json::to_vec(&row).unwrap(), i);
        }

        let evens = mgr.query_eq("status", &json!("even"));
        assert_eq!(evens.len(), 500);

        let odds = mgr.query_eq("status", &json!("odd"));
        assert_eq!(odds.len(), 500);

        // OR 鏌ヨ瑕嗙洊鍏ㄩ儴
        let all = mgr.query_or(&[("status", &json!("even")), ("status", &json!("odd"))]);
        assert_eq!(all.len(), 1000);

        // AND 鏌ヨ锛堝悓瀛楁涓嶅悓鍊硷級搴斾负绌?        let none = mgr.query_and(&[("status", &json!("even")), ("status", &json!("odd"))]);
        assert!(none.is_empty());
    }

    // ===== 15. AND 鏌ヨ缁撴灉涓虹┖ =====

    #[test]
    fn test_and_query_empty_result() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

        let row1 = json!({"status": "active", "city": "beijing"});
        let row2 = json!({"status": "inactive", "city": "shanghai"});

        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
        mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);

        // active 鍜?shanghai 浠庝笉閲嶅彔
        let result = mgr.query_and(&[("status", &json!("active")), ("city", &json!("shanghai"))]);
        assert!(result.is_empty());

        // inactive 鍜?beijing 涔熶粠涓嶉噸鍙?        let result = mgr.query_and(&[("status", &json!("inactive")), ("city", &json!("beijing"))]);
        assert!(result.is_empty());
    }

    // ===== 棰濆锛歳emove_record 涓?remove 涓嶅瓨鍦ㄧ殑 value =====

    #[test]
    fn test_manager_remove_nonexistent_record() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        let row = json!({"status": "active"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 100);

        // 绉婚櫎涓€涓笉瀛樺湪鐨勮褰曪紝涓嶅簲 panic
        let ghost = json!({"status": "ghost"});
        mgr.remove_record(&serde_json::to_vec(&ghost).unwrap(), 999);

        // 鍘熸湁璁板綍涓嶅彈褰卞搷
        assert_eq!(mgr.query_eq("status", &json!("active")), HashSet::from([100]));
    }

    // ===== 棰濆锛歲uery_and/query_or 绌烘潯浠?=====

    #[test]
    fn test_query_and_empty_conditions() {
        let mgr = FieldIndexManager::new(&["status".into()]);
        let result = mgr.query_and(&[]);
        assert!(result.is_empty());
    }

    #[test]
    fn test_query_or_empty_conditions() {
        let mgr = FieldIndexManager::new(&["status".into()]);
        let result = mgr.query_or(&[]);
        assert!(result.is_empty());
    }

    // ===== 棰濆锛歳emove_by_ptr 澶氬瓧娈靛満鏅?=====

    #[test]
    fn test_manager_remove_by_ptr_multi_field() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

        let row1 = json!({"status": "active", "city": "beijing"});
        let row2 = json!({"status": "active", "city": "shanghai"});
        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 1);
        mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 2);

        mgr.remove_by_ptr(1);

        // status=active 鍙墿 ptr 2
        assert_eq!(mgr.query_eq("status", &json!("active")), HashSet::from([2]));
        // city=beijing 琚畬鍏ㄦ竻闄?        assert!(mgr.query_eq("city", &json!("beijing")).is_empty());
        // city=shanghai 浠嶅湪
        assert_eq!(mgr.query_eq("city", &json!("shanghai")), HashSet::from([2]));
    }

    // ===== 16. FieldPostingIndex::values 棰濆娴嬭瘯 =====

    #[test]
    fn test_field_posting_index_values() {
        let mut idx = FieldPostingIndex::default();
        idx.insert("alice", 1);
        idx.insert("bob", 2);
        idx.insert("charlie", 3);
        idx.insert("alice", 4);
        let mut vals = idx.values();
        vals.sort();
        assert_eq!(vals, vec!["alice", "bob", "charlie"]);
    }

    // ===== 17. FieldPostingIndex::len + is_empty 缁勫悎 =====

    #[test]
    fn test_field_posting_index_len_and_empty() {
        let mut idx = FieldPostingIndex::default();
        assert!(idx.is_empty());
        assert_eq!(idx.len(), 0);
        idx.insert("alice", 1);
        idx.insert("alice", 2);
        idx.insert("bob", 3);
        assert!(!idx.is_empty());
        assert_eq!(idx.len(), 3);
        idx.remove("alice", 1);
        idx.remove("alice", 2);
        idx.remove("bob", 3);
        assert!(idx.is_empty());
    }

    // ===== 18. FieldPostingIndex::clear 楠岃瘉鏌ヨ娓呯┖ =====

    #[test]
    fn test_field_posting_index_clear() {
        let mut idx = FieldPostingIndex::default();
        idx.insert("alice", 1);
        idx.insert("bob", 2);
        idx.clear();
        assert!(idx.is_empty());
        assert!(idx.query_eq("alice").is_empty());
        assert!(idx.query_eq("bob").is_empty());
    }

    // ===== 19. FieldPostingIndex 閲嶅 ptr 骞傜瓑锛堝埆鍚嶏級 =====

    #[test]
    fn test_field_posting_index_duplicate_ptr() {
        let mut idx = FieldPostingIndex::default();
        idx.insert("alice", 1);
        idx.insert("alice", 1);
        idx.insert("alice", 1);
        let result = idx.query_eq("alice");
        assert_eq!(result.len(), 1);
        assert!(result.contains(&1));
    }

    // ===== 20. FieldIndexManager::has_field_index 鏈彃鍏ュ墠 =====

    #[test]
    fn test_field_index_manager_has_field_index() {
        let mgr = FieldIndexManager::new(&["status".into(), "city".into()]);
        assert!(!mgr.has_field_index("status"));
        assert!(!mgr.has_field_index("city"));
        assert!(!mgr.has_field_index("age"));
    }

    // ===== 21. FieldIndexManager::indexed_fields 鍒悕 =====

    #[test]
    fn test_field_index_manager_indexed_fields() {
        let mgr = FieldIndexManager::new(&["status".into(), "city".into(), "country".into()]);
        let mut fields = mgr.indexed_fields();
        fields.sort();
        assert_eq!(fields, vec!["city", "country", "status"]);
    }

    // ===== 22. FieldIndexManager::get_field_index 鍒悕 =====

    #[test]
    fn test_field_index_manager_get_field_index() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);
        assert!(mgr.get_field_index("status").is_none());
        let row = json!({"status": "active"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);
        assert!(mgr.get_field_index("status").is_some());
        assert!(mgr.get_field_index("nonexistent").is_none());
    }

    // ===== 23. FieldIndexManager::clear 楠岃瘉 posting 娓呯┖ =====

    #[test]
    fn test_field_index_manager_clear() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);
        let row = json!({"status": "active"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);
        assert!(!mgr.get_field_index("status").unwrap().is_empty());
        mgr.clear();
        assert!(mgr.get_field_index("status").unwrap().is_empty());
    }

    // ===== 24. FieldIndexManager 绌?闈炲璞?JSON 缁煎悎 =====

    #[test]
    fn test_field_index_manager_empty_json() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);
        mgr.insert_record(&[], 1);
        mgr.insert_record(&serde_json::to_vec(&json!("just a string")).unwrap(), 2);
        mgr.insert_record(&serde_json::to_vec(&json!([1, 2, 3])).unwrap(), 3);
        assert!(mgr.query_eq("status", &json!("active")).is_empty());
    }

    // ===== 25. normalize_field_value 杈圭晫鎯呭喌鎵╁睍 =====

    #[test]
    fn test_normalize_edge_cases() {
        assert_eq!(normalize_field_value(&json!(0)), "0");
        assert_eq!(normalize_field_value(&json!(-42)), "-42");
        assert_eq!(normalize_field_value(&json!(0.0)), "0");
        assert_eq!(normalize_field_value(&json!(-3.14)).starts_with("-3.14"), true);
        assert_eq!(normalize_field_value(&json!("")), "");
        let arr = normalize_field_value(&json!([1, 2, 3]));
        assert!(arr.starts_with("["));
        let obj = normalize_field_value(&json!({"key": "value"}));
        assert!(obj.starts_with("{"));
    }

    // ===== 26. FieldIndexManager::remove_record 鍒悕 =====

    #[test]
    fn test_field_index_manager_remove_record() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);
        let row1 = json!({"status": "active"});
        let row2 = json!({"status": "active"});
        let row3 = json!({"status": "inactive"});
        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
        mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);
        mgr.insert_record(&serde_json::to_vec(&row3).unwrap(), 300);

        mgr.remove_record(&serde_json::to_vec(&row1).unwrap(), 100);
        let result = mgr.query_eq("status", &json!("active"));
        assert_eq!(result, HashSet::from([200]));

        let result = mgr.query_eq("status", &json!("inactive"));
        assert_eq!(result, HashSet::from([300]));
    }

    // ===== 27. 澶氬瓧娈电储寮曞悓涓€璁板綍锛堝埆鍚嶏級 =====

    #[test]
    fn test_multiple_indexed_fields_same_record() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into(), "country".into()]);
        let row = json!({"status": "active", "city": "beijing", "country": "CN", "age": 25});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);

        assert_eq!(mgr.query_eq("status", &json!("active")), HashSet::from([1]));
        assert_eq!(mgr.query_eq("city", &json!("beijing")), HashSet::from([1]));
        assert_eq!(mgr.query_eq("country", &json!("CN")), HashSet::from([1]));
        assert!(mgr.query_eq("age", &json!(25)).is_empty());
    }

    // ===== 28. AND 鏌ヨ鏃犻噸鍙犵粨鏋?=====

    #[test]
    fn test_and_query_with_no_overlap() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);
        let row1 = json!({"status": "active", "city": "beijing"});
        let row2 = json!({"status": "inactive", "city": "shanghai"});
        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 1);
        mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 2);

        let result = mgr.query_and(&[("status", &json!("active")), ("city", &json!("shanghai"))]);
        assert!(result.is_empty());
    }

    // ===================================================================
    // 浠ヤ笅涓鸿拷鍔犵殑鏂版祴璇曪紙29 ~ 42锛?    // ===================================================================

    // ===== 29. PostingList contains 琛屼负锛坬uery_eq 涓嶅瓨鍦ㄧ殑鍊硷級 =====

    #[test]
    fn test_posting_contains_nonexistent_value() {
        let mut idx = FieldPostingIndex::default();
        idx.insert("alice", 1);
        idx.insert("bob", 2);

        // query_eq 鍏呭綋 contains 璇箟
        assert!(!idx.query_eq("alice").is_empty());
        assert!(!idx.query_eq("bob").is_empty());
        assert!(idx.query_eq("charlie").is_empty());
        assert!(idx.query_eq("").is_empty());

        // 绉婚櫎鍚庝笉鍐嶅寘鍚?        idx.remove("alice", 1);
        assert!(idx.query_eq("alice").is_empty());
    }

    // ===== 30. 绛夊€兼煡璇紙绮剧‘鍖归厤涓嶅悓鏁版嵁绫诲瀷锛?=====

    #[test]
    fn test_exact_match_different_value_types() {
        let mut mgr = FieldIndexManager::new(&["name".into(), "age".into(), "active".into(), "score".into()]);

        let row = json!({"name": "alice", "age": 25, "active": true, "score": 99.5});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);

        // 瀛楃涓茬簿纭尮閰?        assert_eq!(mgr.query_eq("name", &json!("alice")), HashSet::from([1]));
        assert!(mgr.query_eq("name", &json!("Ali")).is_empty());

        // 鏁板€肩簿纭尮閰?        assert_eq!(mgr.query_eq("age", &json!(25)), HashSet::from([1]));
        assert!(mgr.query_eq("age", &json!(26)).is_empty());

        // 甯冨皵绮剧‘鍖归厤
        assert_eq!(mgr.query_eq("active", &json!(true)), HashSet::from([1]));
        assert!(mgr.query_eq("active", &json!(false)).is_empty());

        // 娴偣绮剧‘鍖归厤
        assert_eq!(mgr.query_eq("score", &json!(99.5)), HashSet::from([1]));
        assert!(mgr.query_eq("score", &json!(99.6)).is_empty());
    }

    // ===== 31. AND + NOT 缁勫悎鏌ヨ =====

    #[test]
    fn test_and_not_combined_query() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

        let rows = vec![
            (json!({"status": "active", "city": "beijing"}), 1u64),
            (json!({"status": "active", "city": "shanghai"}), 2),
            (json!({"status": "inactive", "city": "beijing"}), 3),
            (json!({"status": "inactive", "city": "shanghai"}), 4),
        ];
        for (row, ptr) in &rows {
            mgr.insert_record(&serde_json::to_vec(row).unwrap(), *ptr);
        }

        // AND: status=active AND city=beijing 鈫?{1}
        let and_result = mgr.query_and(&[("status", &json!("active")), ("city", &json!("beijing"))]);
        assert_eq!(and_result, HashSet::from([1]));

        // NOT: NOT(status=active) 鈫?{3, 4}
        let all_ptrs: HashSet<u64> = vec![1, 2, 3, 4].into_iter().collect();
        let not_result = mgr.query_not("status", &json!("active"), &all_ptrs);
        assert_eq!(not_result, HashSet::from([3, 4]));

        // AND + NOT 缁勫悎锛氬厛 AND 寰?{1}锛屽啀鍦?NOT 缁撴灉 {3,4} 涓眰浜ら泦 鈫?绌?        let combined: HashSet<u64> = and_result.intersection(&not_result).cloned().collect();
        assert!(combined.is_empty());

        // 鍙︿竴绉嶇粍鍚堬細NOT(city=beijing) AND status=active 鈫?{2}
        let not_city = mgr.query_not("city", &json!("beijing"), &all_ptrs);
        let active = mgr.query_eq("status", &json!("active"));
        let combined2: HashSet<u64> = not_city.intersection(&active).cloned().collect();
        assert_eq!(combined2, HashSet::from([2]));
    }

    // ===== 32. 澶氬€煎尮閰嶏紙OR 璇箟锛?=====

    #[test]
    fn test_multi_value_match() {
        let mut mgr = FieldIndexManager::new(&["color".into()]);

        let data = vec![
            (json!({"color": "red"}), 1u64),
            (json!({"color": "blue"}), 2),
            (json!({"color": "green"}), 3),
            (json!({"color": "red"}), 4),
            (json!({"color": "yellow"}), 5),
        ];
        for (row, ptr) in &data {
            mgr.insert_record(&serde_json::to_vec(row).unwrap(), *ptr);
        }

        // 澶氬€?OR锛歳ed 鎴?blue 鈫?{1, 4, 2}
        let result = mgr.query_or(&[("color", &json!("red")), ("color", &json!("blue"))]);
        assert_eq!(result, HashSet::from([1, 2, 4]));

        // 鍏ㄥ€?OR 瑕嗙洊鍏ㄩ儴
        let all = mgr.query_or(&[
            ("color", &json!("red")),
            ("color", &json!("blue")),
            ("color", &json!("green")),
            ("color", &json!("yellow")),
        ]);
        assert_eq!(all.len(), 5);
    }

    // ===== 33. 绌虹储寮曟煡璇㈣涓?=====

    #[test]
    fn test_empty_index_query() {
        let mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

        // 鎵€鏈夋煡璇㈠湪绌虹储寮曚笂閮戒笉 panic锛岃繑鍥炵┖闆?        assert!(mgr.query_eq("status", &json!("active")).is_empty());
        assert!(mgr.query_eq("city", &json!("beijing")).is_empty());
        assert!(mgr.query_and(&[("status", &json!("active")), ("city", &json!("beijing"))]).is_empty());
        assert!(mgr.query_or(&[("status", &json!("active")), ("city", &json!("beijing"))]).is_empty());

        let all_ptrs: HashSet<u64> = HashSet::from([1, 2, 3]);
        assert_eq!(mgr.query_not("status", &json!("active"), &all_ptrs), all_ptrs);

        assert!(mgr.get_field_index("status").is_none());
        assert!(!mgr.has_field_index("status"));
    }

    // ===== 34. 澶ч噺 posting 鍘嬪姏娴嬭瘯 =====

    #[test]
    fn test_large_posting_stress() {
        let mut idx = FieldPostingIndex::default();

        let n = 10_000u64;
        // 鎻掑叆 n 鏉¤褰曞埌鍚屼竴涓?value
        for i in 0..n {
            idx.insert("bulk", i);
        }
        assert_eq!(idx.len(), n as usize);
        let result = idx.query_eq("bulk");
        assert_eq!(result.len(), n as usize);

        // 绉婚櫎涓€鍗?        for i in 0..n / 2 {
            idx.remove("bulk", i);
        }
        assert_eq!(idx.len(), (n / 2) as usize);

        // 鍓╀綑鐨?ptr 閮?>= n/2
        let remaining = idx.query_eq("bulk");
        assert!(remaining.iter().all(|&p| p >= n / 2));

        // 娓呯┖鍚庨暱搴︿负 0
        idx.clear();
        assert!(idx.is_empty());
        assert_eq!(idx.len(), 0);
    }

    // ===== 35. 澶ч噺 value 鐨?posting index 缁熻 =====

    #[test]
    fn test_posting_index_many_values_stats() {
        let mut idx = FieldPostingIndex::default();

        // 100 涓笉鍚?value锛屾瘡涓?value 鏈?3 涓?ptr
        for v in 0..100u64 {
            let key = format!("val_{}", v);
            idx.insert(&key, v * 3);
            idx.insert(&key, v * 3 + 1);
            idx.insert(&key, v * 3 + 2);
        }

        // 鎬?record_ptr 鏁?= 100 * 3 = 300
        assert_eq!(idx.len(), 300);
        // values 鏁伴噺 = 100
        let vals = idx.values();
        assert_eq!(vals.len(), 100);

        // 姣忎釜 value 鎭板ソ鏈?3 涓?ptr
        for v in 0..100u64 {
            let key = format!("val_{}", v);
            let result = idx.query_eq(&key);
            assert_eq!(result.len(), 3);
        }
    }

    // ===== 36. normalize_field_value 澶ф暣鏁板拰鐗规畩娴偣鏁?=====

    #[test]
    fn test_normalize_large_numbers() {
        // u64::MAX
        assert_eq!(normalize_field_value(&json!(u64::MAX)), u64::MAX.to_string());
        // i64::MIN
        assert_eq!(normalize_field_value(&json!(i64::MIN)), i64::MIN.to_string());
        // i64::MAX
        assert_eq!(normalize_field_value(&json!(i64::MAX)), i64::MAX.to_string());

        // 娴偣鏁?1.0 搴旇鑼冨寲涓?"1"锛堝幓鎺夊熬閮ㄩ浂鍜屽皬鏁扮偣锛?        let norm = normalize_field_value(&json!(1.0));
        assert_eq!(norm, "1");

        // 娴偣鏁?100.0 鈫?"100"
        let norm = normalize_field_value(&json!(100.0));
        assert_eq!(norm, "100");

        // 0.123 淇濈暀绮惧害
        let norm = normalize_field_value(&json!(0.123));
        assert!(norm.starts_with("0.123"));
    }

    // ===== 37. 绱㈠紩鍚堝苟鎿嶄綔锛坮ebuild_from_records 妯℃嫙鍚堝苟锛?=====

    #[test]
    fn test_index_merge_via_rebuild() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        // 绗竴鎵规暟鎹?        let batch1: Vec<(Vec<u8>, u64)> = (0..50u64)
            .map(|i| {
                let status = if i % 2 == 0 { "even" } else { "odd" };
                let row = json!({"status": status});
                (serde_json::to_vec(&row).unwrap(), i)
            })
            .collect();
        mgr.rebuild_from_records(&batch1);
        assert_eq!(mgr.query_eq("status", &json!("even")).len(), 25);
        assert_eq!(mgr.query_eq("status", &json!("odd")).len(), 25);

        // 绗簩鎵规暟鎹鐩栭噸寤猴紙妯℃嫙 compact 鍚堝苟锛?        let batch2: Vec<(Vec<u8>, u64)> = (100..200u64)
            .map(|i| {
                let status = if i % 3 == 0 { "div3" } else { "other" };
                let row = json!({"status": status});
                (serde_json::to_vec(&row).unwrap(), i)
            })
            .collect();
        mgr.rebuild_from_records(&batch2);

        // 鏃ф暟鎹畬鍏ㄨ娓呴櫎
        assert!(mgr.query_eq("status", &json!("even")).is_empty());
        assert!(mgr.query_eq("status", &json!("odd")).is_empty());
        // 鏂版暟鎹纭?        let div3_count = mgr.query_eq("status", &json!("div3")).len();
        assert!(div3_count > 0);
        let other_count = mgr.query_eq("status", &json!("other")).len();
        assert_eq!(div3_count + other_count, 100);
    }

    // ===== 38. 绱㈠紩缁熻淇℃伅锛歷alues 鏁伴噺鍜屾€昏褰曟暟 =====

    #[test]
    fn test_index_stats() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

        let rows = vec![
            (json!({"status": "active", "city": "beijing"}), 1u64),
            (json!({"status": "active", "city": "shanghai"}), 2),
            (json!({"status": "inactive", "city": "beijing"}), 3),
            (json!({"status": "pending", "city": "shenzhen"}), 4),
        ];
        for (row, ptr) in &rows {
            mgr.insert_record(&serde_json::to_vec(row).unwrap(), *ptr);
        }

        // status 绱㈠紩锛? 涓笉鍚屽€硷紝4 鏉¤褰?        let status_idx = mgr.get_field_index("status").unwrap();
        assert_eq!(status_idx.len(), 4);
        assert_eq!(status_idx.values().len(), 3);

        // city 绱㈠紩锛? 涓笉鍚屽€硷紝4 鏉¤褰?        let city_idx = mgr.get_field_index("city").unwrap();
        assert_eq!(city_idx.len(), 4);
        let mut city_vals = city_idx.values();
        city_vals.sort();
        assert_eq!(city_vals, vec!["beijing", "shanghai", "shenzhen"]);
    }

    // ===== 39. 甯冨皵鍊煎拰 null 鍊肩储寮?=====

    #[test]
    fn test_bool_and_null_indexing() {
        let mut mgr = FieldIndexManager::new(&["verified".into(), "deleted_at".into()]);

        let rows = vec![
            (json!({"verified": true, "deleted_at": null}), 1u64),
            (json!({"verified": false, "deleted_at": null}), 2),
            (json!({"verified": true, "deleted_at": "2024-01-01"}), 3),
            (json!({"verified": false, "deleted_at": null}), 4),
        ];
        for (row, ptr) in &rows {
            mgr.insert_record(&serde_json::to_vec(row).unwrap(), *ptr);
        }

        // 甯冨皵鏌ヨ
        assert_eq!(mgr.query_eq("verified", &json!(true)), HashSet::from([1, 3]));
        assert_eq!(mgr.query_eq("verified", &json!(false)), HashSet::from([2, 4]));

        // null 鏌ヨ
        assert_eq!(mgr.query_eq("deleted_at", &json!(null)), HashSet::from([1, 2, 4]));
        assert_eq!(mgr.query_eq("deleted_at", &json!("2024-01-01")), HashSet::from([3]));
    }

    // ===== 40. NOT 鏌ヨ all_ptrs 涓虹┖ =====

    #[test]
    fn test_not_query_empty_all_ptrs() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        let row = json!({"status": "active"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);

        let empty_ptrs: HashSet<u64> = HashSet::new();
        let result = mgr.query_not("status", &json!("active"), &empty_ptrs);
        assert!(result.is_empty());
    }

    // ===== 41. 鏃犵储寮曞瓧娈甸厤缃椂鐨勮涓?=====

    #[test]
    fn test_no_indexed_fields_configured() {
        let mut mgr = FieldIndexManager::new(&[]);

        let row = json!({"status": "active", "city": "beijing"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);

        // 娌℃湁閰嶇疆浠讳綍绱㈠紩瀛楁锛屾墍鏈夋煡璇㈣繑鍥炵┖
        assert!(mgr.query_eq("status", &json!("active")).is_empty());
        assert!(mgr.query_eq("city", &json!("beijing")).is_empty());
        assert!(mgr.indexed_fields().is_empty());
        assert!(mgr.get_field_index("status").is_none());
    }

    // ===== 42. 鍙岄噸绉婚櫎瀹夊叏鎬?=====

    #[test]
    fn test_double_remove_safety() {
        let mut idx = FieldPostingIndex::default();
        idx.insert("alice", 42);
        idx.insert("alice", 43);

        idx.remove("alice", 42);
        assert_eq!(idx.len(), 1);

        // 鍐嶆绉婚櫎鍚屼竴涓?ptr锛屼笉搴?panic
        idx.remove("alice", 42);
        assert_eq!(idx.len(), 1);

        // 绉婚櫎涓嶅瓨鍦ㄧ殑 value锛屼笉搴?panic
        idx.remove("nonexistent", 99);
        assert_eq!(idx.len(), 1);

        // 绉婚櫎鏈€鍚庝竴涓悗 posting 琚竻鐞?        idx.remove("alice", 43);
        assert!(idx.is_empty());
    }

    // ===== 43. AND 鏌ヨ鍗曟潯浠?=====

    #[test]
    fn test_and_query_single_condition() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        let rows = vec![
            (json!({"status": "active"}), 1u64),
            (json!({"status": "active"}), 2),
            (json!({"status": "inactive"}), 3),
        ];
        for (row, ptr) in &rows {
            mgr.insert_record(&serde_json::to_vec(row).unwrap(), *ptr);
        }

        // 鍗曟潯浠?AND 搴旂瓑浠蜂簬 query_eq
        let result = mgr.query_and(&[("status", &json!("active"))]);
        assert_eq!(result, HashSet::from([1, 2]));
    }

    // ===== 44. remove_record 闈炵储寮曞瓧娈靛簲琚拷鐣?=====

    #[test]
    fn test_remove_record_ignores_non_indexed_fields() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        let row = json!({"status": "active", "city": "beijing"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);

        // remove_record 涓?city 涓嶅湪绱㈠紩瀛楁涓紝搴旇璺宠繃
        mgr.remove_record(&serde_json::to_vec(&row).unwrap(), 1);

        // status 绱㈠紩涓?ptr 1 琚Щ闄?        assert!(mgr.query_eq("status", &json!("active")).is_empty());
    }

    // ===== 45. 澶ч噺瀛楁绱㈠紩绠＄悊鍣ㄥ帇鍔涙祴璇?=====

    #[test]
    fn test_manager_many_fields_stress() {
        let fields: Vec<String> = (0..20).map(|i| format!("field_{}", i)).collect();
        let mut mgr = FieldIndexManager::new(&fields);

        // 姣忔潯璁板綍鍖呭惈鎵€鏈?20 涓瓧娈?        for i in 0..200u64 {
            let mut map = serde_json::Map::new();
            for f in 0..20 {
                map.insert(format!("field_{}", f), json!(format!("val_{}", i % 5)));
            }
            let row = serde_json::Value::Object(map);
            mgr.insert_record(&serde_json::to_vec(&row).unwrap(), i);
        }

        // 姣忎釜瀛楁绱㈠紩搴旀湁 200 鏉¤褰?        for f in 0..20 {
            let field = format!("field_{}", f);
            let idx = mgr.get_field_index(&field).unwrap();
            assert_eq!(idx.len(), 200);
            // 5 涓笉鍚岀殑鍊?            assert_eq!(idx.values().len(), 5);
        }

        // 璺ㄥ瓧娈?AND 鏌ヨ
        let result = mgr.query_and(&[
            ("field_0", &json!("val_0")),
            ("field_1", &json!("val_0")),
        ]);
        // i % 5 == 0 for both field_0 and field_1 鈫?same records (0, 5, 10, ..., 195) = 40
        assert_eq!(result.len(), 40);
    }
}
