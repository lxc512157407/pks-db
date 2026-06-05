/// 字段索引模块
///
/// 基于 Posting List 的等值查询索引（后续可替换为 Roaring Bitmap）
///
/// 设计：
/// - field_name → FieldPostingIndex
/// - FieldPostingIndex 内部：field_value → HashSet<record_ptr>
/// - 支持 AND / OR / NOT 的集合交并差
/// - 仅对 indexed 字段构建
///
/// 对接路径：
/// - 写入时：insert() 更新索引（Active Region）
/// - 删除时：remove() 从索引移除
/// - 查询时：query_eq() / query_and() / query_or() / query_not()
/// - compact 后：clear() + rebuild_from_records() 重建
use std::collections::{HashMap, HashSet};

/// 单个字段的 posting list 索引
///
/// field_value (规范化为 String) → 包含该值的 record_ptr 集合
#[derive(Debug, Clone, Default)]
pub struct FieldPostingIndex {
    postings: HashMap<String, HashSet<u64>>,
}

impl FieldPostingIndex {
    /// 插入一条记录到索引
    pub fn insert(&mut self, field_value: &str, record_ptr: u64) {
        self.postings
            .entry(field_value.to_string())
            .or_default()
            .insert(record_ptr);
    }

    /// 从索引中移除一条记录
    pub fn remove(&mut self, field_value: &str, record_ptr: u64) {
        if let Some(set) = self.postings.get_mut(field_value) {
            set.remove(&record_ptr);
            if set.is_empty() {
                self.postings.remove(field_value);
            }
        }
    }

    /// 等值查询：返回匹配指定字段值的所有 record_ptr
    pub fn query_eq(&self, field_value: &str) -> HashSet<u64> {
        self.postings
            .get(field_value)
            .cloned()
            .unwrap_or_default()
    }

    /// 返回该字段所有可能的值
    pub fn values(&self) -> Vec<String> {
        self.postings.keys().cloned().collect()
    }

    /// 总记录数（去重后的 record_ptr 数）
    pub fn len(&self) -> usize {
        self.postings.values().map(|s| s.len()).sum()
    }

    /// 是否为空
    pub fn is_empty(&self) -> bool {
        self.postings.is_empty()
    }

    /// 清空索引
    pub fn clear(&mut self) {
        self.postings.clear();
    }
}

/// 多字段索引管理器
///
/// field_name → FieldPostingIndex
#[derive(Debug, Clone, Default)]
pub struct FieldIndexManager {
    indexes: HashMap<String, FieldPostingIndex>,
    /// 哪些字段需要建索引
    indexed_fields: HashSet<String>,
}

impl FieldIndexManager {
    /// 创建新的字段索引管理器
    pub fn new(indexed_fields: &[String]) -> Self {
        Self {
            indexes: HashMap::new(),
            indexed_fields: indexed_fields.iter().cloned().collect(),
        }
    }
}

/// bincode 1.3 流式读取游标，用于跳过非索引字段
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

    /// 跳过一个 BincodeValue 的字节（不分配）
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

    /// 读取一个 BincodeValue 并直接转为规范化字符串（不分配中间 BincodeValue）
    fn read_bincode_value_as_string(&mut self) -> Option<String> {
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
                // Array/Object → 跳过并返回 "null"
                if !self.skip_bincode_value_rest(variant) { return None; }
                Some("null".to_string())
            }
            _ => None,
        }
    }

    /// 跳过 variant 已读取后的剩余字节（variant tag 已消费）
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
    /// 插入一条记录到所有 indexed 字段索引
    ///
    /// bincode 路径：流式扫描，只反序列化 indexed 字段，跳过非索引字段的值字节
    /// JSON 路径：直接查找 indexed 字段而非遍历全部
    pub fn insert_record(&mut self, value_json: &[u8], record_ptr: u64) {
        if value_json.is_empty() || self.indexed_fields.is_empty() {
            return;
        }

        if value_json[0] == 1 {
            // bincode 格式：流式扫描，跳过非索引字段
            let data = &value_json[1..];
            let mut cursor = BincodeCursor { data, pos: 0 };
            // 跳过 key (i64, 8 bytes)
            if cursor.pos + 8 > data.len() { return; }
            cursor.pos += 8;
            // 读取 values Vec 长度
            let Some(vec_len) = cursor.read_u64() else { return; };
            for _ in 0..vec_len {
                // 读取字段名
                let Some(field_name) = cursor.read_string() else { return; };
                let is_indexed = self.indexed_fields.contains(&field_name);
                if is_indexed {
                    // 反序列化 BincodeValue 并规范化
                    let Some(normalized) = cursor.read_bincode_value_as_string() else { return; };
                    let index = self.indexes.entry(field_name).or_default();
                    index.insert(&normalized, record_ptr);
                } else {
                    // 跳过 BincodeValue 字节
                    if !cursor.skip_bincode_value() { return; }
                }
            }
        } else {
            // JSON 格式：直接查找 indexed 字段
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

    /// 从所有字段索引中移除一条记录
    pub fn remove_record(&mut self, value_json: &[u8], record_ptr: u64) {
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

    /// 从所有字段索引中移除一条记录（仅知道 key，不知道 value 时）
    /// 需要遍历所有 posting list 查找包含该 record_ptr 的条目
    pub fn remove_by_ptr(&mut self, record_ptr: u64) {
        for index in self.indexes.values_mut() {
            for set in index.postings.values_mut() {
                set.remove(&record_ptr);
            }
            // 清理空 posting
            index.postings.retain(|_, set| !set.is_empty());
        }
    }

    /// 单字段等值查询
    pub fn query_eq(&self, field: &str, value: &serde_json::Value) -> HashSet<u64> {
        let normalized = normalize_field_value(value);
        self.indexes
            .get(field)
            .map(|idx| idx.query_eq(&normalized))
            .unwrap_or_default()
    }

    /// 多字段 AND 查询：所有条件同时满足
    ///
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

    /// 多字段 OR 查询：任意条件满足
    pub fn query_or(&self, conditions: &[(&str, &serde_json::Value)]) -> HashSet<u64> {
        let mut result = HashSet::new();
        for (field, value) in conditions {
            let matched = self.query_eq(field, value);
            result.extend(matched);
        }
        result
    }

    /// NOT 查询：返回不在指定条件中的所有 record_ptr
    ///
    /// all_ptrs: 当前 namespace 的所有 record_ptr
    pub fn query_not(
        &self,
        field: &str,
        value: &serde_json::Value,
        all_ptrs: &HashSet<u64>,
    ) -> HashSet<u64> {
        let matched = self.query_eq(field, value);
        all_ptrs.difference(&matched).cloned().collect()
    }

    /// 清空所有索引
    pub fn clear(&mut self) {
        for index in self.indexes.values_mut() {
            index.clear();
        }
    }

    /// 获取指定字段的索引（如果存在）
    pub fn get_field_index(&self, field: &str) -> Option<&FieldPostingIndex> {
        self.indexes.get(field)
    }

    /// 是否有指定字段的索引
    pub fn has_field_index(&self, field: &str) -> bool {
        self.indexed_fields.contains(field) && self.indexes.contains_key(field)
    }

    /// 获取所有已索引的字段名
    pub fn indexed_fields(&self) -> Vec<String> {
        self.indexed_fields.iter().cloned().collect()
    }

    /// 从记录列表重建所有索引
    ///
    /// records: [(payload, record_ptr)]
    pub fn rebuild_from_records(&mut self, records: &[(Vec<u8>, u64)]) {
        self.clear();
        for (payload, record_ptr) in records {
            self.insert_record(payload, *record_ptr);
        }
    }
}

/// 将 JSON 值规范化为索引用的字符串
///
/// 数值统一为字符串表示以支持等值查询
/// 字符串直接使用
/// 布尔值转为 "true" / "false"
/// null 转为 "null"
/// 其他类型转为 JSON 字符串
fn normalize_field_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => {
            // 统一数值表示：浮点数去掉尾随零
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

        // 移除最后一个后整个 posting 被清理
        idx.remove("alice", 2);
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

        // 查询 status=active
        let result = mgr.query_eq("status", &json!("active"));
        assert_eq!(result, HashSet::from([100, 200]));

        // 查询 city=beijing
        let result = mgr.query_eq("city", &json!("beijing"));
        assert_eq!(result, HashSet::from([100, 300]));

        // age 字段不在 indexed 列表中
        let result = mgr.query_eq("age", &json!(25));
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

        // status=active AND city=beijing → 只有 record 100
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

        // 移除 ptr=100
        mgr.remove_by_ptr(100);

        let result = mgr.query_eq("status", &json!("active"));
        assert_eq!(result, HashSet::from([200]));
    }

    #[test]
    fn test_field_index_rebuild() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        // 先插入一些数据
        let row1 = json!({"status": "active"});
        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);

        // 重建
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

        // 旧数据被清除
        let result = mgr.query_eq("status", &json!("active"));
        assert!(!result.contains(&100));
    }

    #[test]
    fn test_normalize_field_value() {
        assert_eq!(normalize_field_value(&json!("hello")), "hello");
        assert_eq!(normalize_field_value(&json!(42)), "42");
        assert_eq!(normalize_field_value(&json!(true)), "true");
        assert_eq!(normalize_field_value(&json!(null)), "null");
        // 浮点数精度
        let norm = normalize_field_value(&json!(3.14));
        assert!(norm.starts_with("3.14"));
    }
}
