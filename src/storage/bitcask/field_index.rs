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

    // ===== 1. FieldPostingIndex::values =====

    #[test]
    fn test_posting_index_values() {
        let mut idx = FieldPostingIndex::default();
        idx.insert("alice", 1);
        idx.insert("bob", 2);
        idx.insert("charlie", 3);
        idx.insert("alice", 4); // 重复 key，不增加新 value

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

        // 移除不存在的 ptr 不影响长度
        idx.remove("a", 999);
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

    // ===== 5. FieldPostingIndex 重复 ptr 幂等 =====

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

        // 未插入数据前，indexed_fields 包含但 indexes 尚无对应条目
        // has_field_index 要求 indexed_fields 包含 AND indexes 包含
        assert!(!mgr.has_field_index("status"));

        // 插入数据后 indexes 中创建了条目
        let row = json!({"status": "active", "city": "beijing"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);
        assert!(mgr.has_field_index("status"));
        assert!(mgr.has_field_index("city"));

        // 非索引字段
        assert!(!mgr.has_field_index("age"));
    }

    // ===== 7. FieldIndexManager::indexed_fields =====

    #[test]
    fn test_manager_indexed_fields() {
        let mut mgr = FieldIndexManager::new(&["a".into(), "b".into(), "c".into()]);
        let mut fields = mgr.indexed_fields();
        fields.sort();
        assert_eq!(fields, vec!["a", "b", "c"]);
    }

    // ===== 8. FieldIndexManager::get_field_index =====

    #[test]
    fn test_manager_get_field_index() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        // 未插入数据 → None
        assert!(mgr.get_field_index("status").is_none());

        // 插入数据后 → Some
        let row = json!({"status": "active"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);
        assert!(mgr.get_field_index("status").is_some());

        // 非索引字段 → None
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

        // 查询返回空
        assert!(mgr.query_eq("status", &json!("active")).is_empty());
        assert!(mgr.query_eq("city", &json!("beijing")).is_empty());
        // indexed_fields 配置仍保留
        assert!(!mgr.indexed_fields.is_empty());
    }

    // ===== 10. FieldIndexManager 空/非对象 JSON =====

    #[test]
    fn test_manager_insert_empty_json() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);
        // 空字节不应 panic
        mgr.insert_record(&[], 1);
        assert!(mgr.query_eq("status", &json!("active")).is_empty());
    }

    #[test]
    fn test_manager_insert_non_object_json() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);
        // JSON 数组不应 panic
        let arr = serde_json::to_vec(&json!([1, 2, 3])).unwrap();
        mgr.insert_record(&arr, 1);
        // JSON 字符串不应 panic
        let s = serde_json::to_vec(&json!("just a string")).unwrap();
        mgr.insert_record(&s, 2);
        // JSON null 不应 panic
        let n = serde_json::to_vec(&json!(null)).unwrap();
        mgr.insert_record(&n, 3);

        assert!(mgr.query_eq("status", &json!(1)).is_empty());
    }

    // ===== 11. normalize_field_value 边界情况 =====

    #[test]
    fn test_normalize_field_value_edge_cases() {
        // 浮点数 0.0
        assert_eq!(normalize_field_value(&json!(0.0)), "0");
        // 负数
        assert_eq!(normalize_field_value(&json!(-42)), "-42");
        assert_eq!(normalize_field_value(&json!(-3.14)), normalize_field_value(&json!(-3.14)));
        // 空字符串
        assert_eq!(normalize_field_value(&json!("")), "");
        // 嵌套对象 → JSON 字符串
        let nested = normalize_field_value(&json!({"a": 1}));
        assert!(nested.contains("a"));
        // 数组 → JSON 字符串
        let arr = normalize_field_value(&json!([1, 2, 3]));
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

        // 移除 record 100（status=active）
        mgr.remove_record(&serde_json::to_vec(&row1).unwrap(), 100);

        let result = mgr.query_eq("status", &json!("active"));
        assert_eq!(result, HashSet::from([200]));

        let result = mgr.query_eq("status", &json!("inactive"));
        assert_eq!(result, HashSet::from([300]));
    }

    // ===== 13. 多字段索引同一记录 =====

    #[test]
    fn test_manager_multiple_indexed_fields_same_record() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into(), "role".into()]);

        let row = json!({"status": "active", "city": "beijing", "role": "admin", "age": 25});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 42);

        // 每个索引字段都能独立查询到
        assert_eq!(mgr.query_eq("status", &json!("active")), HashSet::from([42]));
        assert_eq!(mgr.query_eq("city", &json!("beijing")), HashSet::from([42]));
        assert_eq!(mgr.query_eq("role", &json!("admin")), HashSet::from([42]));

        // 非索引字段查不到
        assert!(mgr.query_eq("age", &json!(25)).is_empty());

        // AND 跨字段查询
        let result = mgr.query_and(&[
            ("status", &json!("active")),
            ("city", &json!("beijing")),
            ("role", &json!("admin")),
        ]);
        assert_eq!(result, HashSet::from([42]));

        // AND 查询排除不匹配的
        let result = mgr.query_and(&[
            ("status", &json!("active")),
            ("city", &json!("shanghai")),
        ]);
        assert!(result.is_empty());
    }

    // ===== 14. 大量记录 =====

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

        // OR 查询覆盖全部
        let all = mgr.query_or(&[("status", &json!("even")), ("status", &json!("odd"))]);
        assert_eq!(all.len(), 1000);

        // AND 查询（同字段不同值）应为空
        let none = mgr.query_and(&[("status", &json!("even")), ("status", &json!("odd"))]);
        assert!(none.is_empty());
    }

    // ===== 15. AND 查询结果为空 =====

    #[test]
    fn test_and_query_empty_result() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

        let row1 = json!({"status": "active", "city": "beijing"});
        let row2 = json!({"status": "inactive", "city": "shanghai"});

        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 100);
        mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 200);

        // active 和 shanghai 从不重叠
        let result = mgr.query_and(&[("status", &json!("active")), ("city", &json!("shanghai"))]);
        assert!(result.is_empty());

        // inactive 和 beijing 也从不重叠
        let result = mgr.query_and(&[("status", &json!("inactive")), ("city", &json!("beijing"))]);
        assert!(result.is_empty());
    }

    // ===== 额外：remove_record 中 remove 不存在的 value =====

    #[test]
    fn test_manager_remove_nonexistent_record() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        let row = json!({"status": "active"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 100);

        // 移除一个不存在的记录，不应 panic
        let ghost = json!({"status": "ghost"});
        mgr.remove_record(&serde_json::to_vec(&ghost).unwrap(), 999);

        // 原有记录不受影响
        assert_eq!(mgr.query_eq("status", &json!("active")), HashSet::from([100]));
    }

    // ===== 额外：query_and/query_or 空条件 =====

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

    // ===== 额外：remove_by_ptr 多字段场景 =====

    #[test]
    fn test_manager_remove_by_ptr_multi_field() {
        let mut mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

        let row1 = json!({"status": "active", "city": "beijing"});
        let row2 = json!({"status": "active", "city": "shanghai"});
        mgr.insert_record(&serde_json::to_vec(&row1).unwrap(), 1);
        mgr.insert_record(&serde_json::to_vec(&row2).unwrap(), 2);

        mgr.remove_by_ptr(1);

        // status=active 只剩 ptr 2
        assert_eq!(mgr.query_eq("status", &json!("active")), HashSet::from([2]));
        // city=beijing 被完全清除
        assert!(mgr.query_eq("city", &json!("beijing")).is_empty());
        // city=shanghai 仍在
        assert_eq!(mgr.query_eq("city", &json!("shanghai")), HashSet::from([2]));
    }

    // ===== 16. FieldPostingIndex::values 额外测试 =====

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

    // ===== 17. FieldPostingIndex::len + is_empty 组合 =====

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

    // ===== 18. FieldPostingIndex::clear 验证查询清空 =====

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

    // ===== 19. FieldPostingIndex 重复 ptr 幂等（别名） =====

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

    // ===== 20. FieldIndexManager::has_field_index 未插入前 =====

    #[test]
    fn test_field_index_manager_has_field_index() {
        let mgr = FieldIndexManager::new(&["status".into(), "city".into()]);
        assert!(!mgr.has_field_index("status"));
        assert!(!mgr.has_field_index("city"));
        assert!(!mgr.has_field_index("age"));
    }

    // ===== 21. FieldIndexManager::indexed_fields 别名 =====

    #[test]
    fn test_field_index_manager_indexed_fields() {
        let mgr = FieldIndexManager::new(&["status".into(), "city".into(), "country".into()]);
        let mut fields = mgr.indexed_fields();
        fields.sort();
        assert_eq!(fields, vec!["city", "country", "status"]);
    }

    // ===== 22. FieldIndexManager::get_field_index 别名 =====

    #[test]
    fn test_field_index_manager_get_field_index() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);
        assert!(mgr.get_field_index("status").is_none());
        let row = json!({"status": "active"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);
        assert!(mgr.get_field_index("status").is_some());
        assert!(mgr.get_field_index("nonexistent").is_none());
    }

    // ===== 23. FieldIndexManager::clear 验证 posting 清空 =====

    #[test]
    fn test_field_index_manager_clear() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);
        let row = json!({"status": "active"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);
        assert!(!mgr.get_field_index("status").unwrap().is_empty());
        mgr.clear();
        assert!(mgr.get_field_index("status").unwrap().is_empty());
    }

    // ===== 24. FieldIndexManager 空/非对象 JSON 综合 =====

    #[test]
    fn test_field_index_manager_empty_json() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);
        mgr.insert_record(&[], 1);
        mgr.insert_record(&serde_json::to_vec(&json!("just a string")).unwrap(), 2);
        mgr.insert_record(&serde_json::to_vec(&json!([1, 2, 3])).unwrap(), 3);
        assert!(mgr.query_eq("status", &json!("active")).is_empty());
    }

    // ===== 25. normalize_field_value 边界情况扩展 =====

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

    // ===== 26. FieldIndexManager::remove_record 别名 =====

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

    // ===== 27. 多字段索引同一记录（别名） =====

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

    // ===== 28. AND 查询无重叠结果 =====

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
    // 以下为追加的新测试（29 ~ 42）
    // ===================================================================

    // ===== 29. PostingList contains 行为（query_eq 不存在的值） =====

    #[test]
    fn test_posting_contains_nonexistent_value() {
        let mut idx = FieldPostingIndex::default();
        idx.insert("alice", 1);
        idx.insert("bob", 2);

        // query_eq 充当 contains 语义
        assert!(!idx.query_eq("alice").is_empty());
        assert!(!idx.query_eq("bob").is_empty());
        assert!(idx.query_eq("charlie").is_empty());
        assert!(idx.query_eq("").is_empty());

        // 移除后不再包含
        idx.remove("alice", 1);
        assert!(idx.query_eq("alice").is_empty());
    }

    // ===== 30. 等值查询（精确匹配不同数据类型） =====

    #[test]
    fn test_exact_match_different_value_types() {
        let mut mgr = FieldIndexManager::new(&["name".into(), "age".into(), "active".into(), "score".into()]);

        let row = json!({"name": "alice", "age": 25, "active": true, "score": 99.5});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);

        // 字符串精确匹配
        assert_eq!(mgr.query_eq("name", &json!("alice")), HashSet::from([1]));
        assert!(mgr.query_eq("name", &json!("Ali")).is_empty());

        // 数值精确匹配
        assert_eq!(mgr.query_eq("age", &json!(25)), HashSet::from([1]));
        assert!(mgr.query_eq("age", &json!(26)).is_empty());

        // 布尔精确匹配
        assert_eq!(mgr.query_eq("active", &json!(true)), HashSet::from([1]));
        assert!(mgr.query_eq("active", &json!(false)).is_empty());

        // 浮点精确匹配
        assert_eq!(mgr.query_eq("score", &json!(99.5)), HashSet::from([1]));
        assert!(mgr.query_eq("score", &json!(99.6)).is_empty());
    }

    // ===== 31. AND + NOT 组合查询 =====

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

        // AND: status=active AND city=beijing → {1}
        let and_result = mgr.query_and(&[("status", &json!("active")), ("city", &json!("beijing"))]);
        assert_eq!(and_result, HashSet::from([1]));

        // NOT: NOT(status=active) → {3, 4}
        let all_ptrs: HashSet<u64> = vec![1, 2, 3, 4].into_iter().collect();
        let not_result = mgr.query_not("status", &json!("active"), &all_ptrs);
        assert_eq!(not_result, HashSet::from([3, 4]));

        // AND + NOT 组合：先 AND 得 {1}，再在 NOT 结果 {3,4} 中求交集 → 空
        let combined: HashSet<u64> = and_result.intersection(&not_result).cloned().collect();
        assert!(combined.is_empty());

        // 另一种组合：NOT(city=beijing) AND status=active → {2}
        let not_city = mgr.query_not("city", &json!("beijing"), &all_ptrs);
        let active = mgr.query_eq("status", &json!("active"));
        let combined2: HashSet<u64> = not_city.intersection(&active).cloned().collect();
        assert_eq!(combined2, HashSet::from([2]));
    }

    // ===== 32. 多值匹配（OR 语义） =====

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

        // 多值 OR：red 或 blue → {1, 4, 2}
        let result = mgr.query_or(&[("color", &json!("red")), ("color", &json!("blue"))]);
        assert_eq!(result, HashSet::from([1, 2, 4]));

        // 全值 OR 覆盖全部
        let all = mgr.query_or(&[
            ("color", &json!("red")),
            ("color", &json!("blue")),
            ("color", &json!("green")),
            ("color", &json!("yellow")),
        ]);
        assert_eq!(all.len(), 5);
    }

    // ===== 33. 空索引查询行为 =====

    #[test]
    fn test_empty_index_query() {
        let mgr = FieldIndexManager::new(&["status".into(), "city".into()]);

        // 所有查询在空索引上都不 panic，返回空集
        assert!(mgr.query_eq("status", &json!("active")).is_empty());
        assert!(mgr.query_eq("city", &json!("beijing")).is_empty());
        assert!(mgr.query_and(&[("status", &json!("active")), ("city", &json!("beijing"))]).is_empty());
        assert!(mgr.query_or(&[("status", &json!("active")), ("city", &json!("beijing"))]).is_empty());

        let all_ptrs: HashSet<u64> = HashSet::from([1, 2, 3]);
        assert_eq!(mgr.query_not("status", &json!("active"), &all_ptrs), all_ptrs);

        assert!(mgr.get_field_index("status").is_none());
        assert!(!mgr.has_field_index("status"));
    }

    // ===== 34. 大量 posting 压力测试 =====

    #[test]
    fn test_large_posting_stress() {
        let mut idx = FieldPostingIndex::default();

        let n = 10_000u64;
        // 插入 n 条记录到同一个 value
        for i in 0..n {
            idx.insert("bulk", i);
        }
        assert_eq!(idx.len(), n as usize);
        let result = idx.query_eq("bulk");
        assert_eq!(result.len(), n as usize);

        // 移除一半
        for i in 0..n / 2 {
            idx.remove("bulk", i);
        }
        assert_eq!(idx.len(), (n / 2) as usize);

        // 剩余的 ptr 都 >= n/2
        let remaining = idx.query_eq("bulk");
        assert!(remaining.iter().all(|&p| p >= n / 2));

        // 清空后长度为 0
        idx.clear();
        assert!(idx.is_empty());
        assert_eq!(idx.len(), 0);
    }

    // ===== 35. 大量 value 的 posting index 统计 =====

    #[test]
    fn test_posting_index_many_values_stats() {
        let mut idx = FieldPostingIndex::default();

        // 100 个不同 value，每个 value 有 3 个 ptr
        for v in 0..100u64 {
            let key = format!("val_{}", v);
            idx.insert(&key, v * 3);
            idx.insert(&key, v * 3 + 1);
            idx.insert(&key, v * 3 + 2);
        }

        // 总 record_ptr 数 = 100 * 3 = 300
        assert_eq!(idx.len(), 300);
        // values 数量 = 100
        let vals = idx.values();
        assert_eq!(vals.len(), 100);

        // 每个 value 恰好有 3 个 ptr
        for v in 0..100u64 {
            let key = format!("val_{}", v);
            let result = idx.query_eq(&key);
            assert_eq!(result.len(), 3);
        }
    }

    // ===== 36. normalize_field_value 大整数和特殊浮点数 =====

    #[test]
    fn test_normalize_large_numbers() {
        // u64::MAX
        assert_eq!(normalize_field_value(&json!(u64::MAX)), u64::MAX.to_string());
        // i64::MIN
        assert_eq!(normalize_field_value(&json!(i64::MIN)), i64::MIN.to_string());
        // i64::MAX
        assert_eq!(normalize_field_value(&json!(i64::MAX)), i64::MAX.to_string());

        // 浮点数 1.0 应规范化为 "1"（去掉尾部零和小数点）
        let norm = normalize_field_value(&json!(1.0));
        assert_eq!(norm, "1");

        // 浮点数 100.0 → "100"
        let norm = normalize_field_value(&json!(100.0));
        assert_eq!(norm, "100");

        // 0.123 保留精度
        let norm = normalize_field_value(&json!(0.123));
        assert!(norm.starts_with("0.123"));
    }

    // ===== 37. 索引合并操作（rebuild_from_records 模拟合并） =====

    #[test]
    fn test_index_merge_via_rebuild() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        // 第一批数据
        let batch1: Vec<(Vec<u8>, u64)> = (0..50u64)
            .map(|i| {
                let status = if i % 2 == 0 { "even" } else { "odd" };
                let row = json!({"status": status});
                (serde_json::to_vec(&row).unwrap(), i)
            })
            .collect();
        mgr.rebuild_from_records(&batch1);
        assert_eq!(mgr.query_eq("status", &json!("even")).len(), 25);
        assert_eq!(mgr.query_eq("status", &json!("odd")).len(), 25);

        // 第二批数据覆盖重建（模拟 compact 合并）
        let batch2: Vec<(Vec<u8>, u64)> = (100..200u64)
            .map(|i| {
                let status = if i % 3 == 0 { "div3" } else { "other" };
                let row = json!({"status": status});
                (serde_json::to_vec(&row).unwrap(), i)
            })
            .collect();
        mgr.rebuild_from_records(&batch2);

        // 旧数据完全被清除
        assert!(mgr.query_eq("status", &json!("even")).is_empty());
        assert!(mgr.query_eq("status", &json!("odd")).is_empty());
        // 新数据正确
        let div3_count = mgr.query_eq("status", &json!("div3")).len();
        assert!(div3_count > 0);
        let other_count = mgr.query_eq("status", &json!("other")).len();
        assert_eq!(div3_count + other_count, 100);
    }

    // ===== 38. 索引统计信息：values 数量和总记录数 =====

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

        // status 索引：3 个不同值，4 条记录
        let status_idx = mgr.get_field_index("status").unwrap();
        assert_eq!(status_idx.len(), 4);
        assert_eq!(status_idx.values().len(), 3);

        // city 索引：3 个不同值，4 条记录
        let city_idx = mgr.get_field_index("city").unwrap();
        assert_eq!(city_idx.len(), 4);
        let mut city_vals = city_idx.values();
        city_vals.sort();
        assert_eq!(city_vals, vec!["beijing", "shanghai", "shenzhen"]);
    }

    // ===== 39. 布尔值和 null 值索引 =====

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

        // 布尔查询
        assert_eq!(mgr.query_eq("verified", &json!(true)), HashSet::from([1, 3]));
        assert_eq!(mgr.query_eq("verified", &json!(false)), HashSet::from([2, 4]));

        // null 查询
        assert_eq!(mgr.query_eq("deleted_at", &json!(null)), HashSet::from([1, 2, 4]));
        assert_eq!(mgr.query_eq("deleted_at", &json!("2024-01-01")), HashSet::from([3]));
    }

    // ===== 40. NOT 查询 all_ptrs 为空 =====

    #[test]
    fn test_not_query_empty_all_ptrs() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        let row = json!({"status": "active"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);

        let empty_ptrs: HashSet<u64> = HashSet::new();
        let result = mgr.query_not("status", &json!("active"), &empty_ptrs);
        assert!(result.is_empty());
    }

    // ===== 41. 无索引字段配置时的行为 =====

    #[test]
    fn test_no_indexed_fields_configured() {
        let mut mgr = FieldIndexManager::new(&[]);

        let row = json!({"status": "active", "city": "beijing"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);

        // 没有配置任何索引字段，所有查询返回空
        assert!(mgr.query_eq("status", &json!("active")).is_empty());
        assert!(mgr.query_eq("city", &json!("beijing")).is_empty());
        assert!(mgr.indexed_fields().is_empty());
        assert!(mgr.get_field_index("status").is_none());
    }

    // ===== 42. 双重移除安全性 =====

    #[test]
    fn test_double_remove_safety() {
        let mut idx = FieldPostingIndex::default();
        idx.insert("alice", 42);
        idx.insert("alice", 43);

        idx.remove("alice", 42);
        assert_eq!(idx.len(), 1);

        // 再次移除同一个 ptr，不应 panic
        idx.remove("alice", 42);
        assert_eq!(idx.len(), 1);

        // 移除不存在的 value，不应 panic
        idx.remove("nonexistent", 99);
        assert_eq!(idx.len(), 1);

        // 移除最后一个后 posting 被清理
        idx.remove("alice", 43);
        assert!(idx.is_empty());
    }

    // ===== 43. AND 查询单条件 =====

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

        // 单条件 AND 应等价于 query_eq
        let result = mgr.query_and(&[("status", &json!("active"))]);
        assert_eq!(result, HashSet::from([1, 2]));
    }

    // ===== 44. remove_record 非索引字段应被忽略 =====

    #[test]
    fn test_remove_record_ignores_non_indexed_fields() {
        let mut mgr = FieldIndexManager::new(&["status".into()]);

        let row = json!({"status": "active", "city": "beijing"});
        mgr.insert_record(&serde_json::to_vec(&row).unwrap(), 1);

        // remove_record 中 city 不在索引字段中，应被跳过
        mgr.remove_record(&serde_json::to_vec(&row).unwrap(), 1);

        // status 索引中 ptr 1 被移除
        assert!(mgr.query_eq("status", &json!("active")).is_empty());
    }

    // ===== 45. 大量字段索引管理器压力测试 =====

    #[test]
    fn test_manager_many_fields_stress() {
        let fields: Vec<String> = (0..20).map(|i| format!("field_{}", i)).collect();
        let mut mgr = FieldIndexManager::new(&fields);

        // 每条记录包含所有 20 个字段
        for i in 0..200u64 {
            let mut map = serde_json::Map::new();
            for f in 0..20 {
                map.insert(format!("field_{}", f), json!(format!("val_{}", i % 5)));
            }
            let row = serde_json::Value::Object(map);
            mgr.insert_record(&serde_json::to_vec(&row).unwrap(), i);
        }

        // 每个字段索引应有 200 条记录
        for f in 0..20 {
            let field = format!("field_{}", f);
            let idx = mgr.get_field_index(&field).unwrap();
            assert_eq!(idx.len(), 200);
            // 5 个不同的值
            assert_eq!(idx.values().len(), 5);
        }

        // 跨字段 AND 查询
        let result = mgr.query_and(&[
            ("field_0", &json!("val_0")),
            ("field_1", &json!("val_0")),
        ]);
        // i % 5 == 0 for both field_0 and field_1 → same records (0, 5, 10, ..., 195) = 40
        assert_eq!(result.len(), 40);
    }
}
