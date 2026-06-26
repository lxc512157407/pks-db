/// 鍒楀瓨瀛樺偍寮曟搸 鈥?鍩轰簬 SIGMOD'26 L3 鎬濇兂閫傞厤
///
/// L3: A GPU-Native Co-Designed Data Format for Learned Lossless
/// Lightweight Compression (SIGMOD'26, 娓呭崕/浜哄ぇ)
///
/// 鏍稿績鎬濇兂閫傞厤鍒板祵鍏ュ紡 CPU 鍦烘櫙锛?///   - 鍒楀紡瀛樺偍锛氭瘡鍒楃嫭绔嬪瓨鍌紝鏀寔鍙壂鎻忛渶瑕佺殑鍒?///   - 杞婚噺鍘嬬缉锛欱it-Packing / RLE / Dictionary Encoding
///   - 鍚戦噺鍖栨壂鎻忥細鎵归噺澶勭悊 SIMD 鍙嬪ソ鐨勬暟鎹潡
///   - Zone Map锛氬垪绾?min/max 缁熻鍔犻€熻繃婊?///   - Null Bitmap锛氶珮鏁堢┖鍊煎鐞?///
/// 鏁版嵁甯冨眬锛?///   ColumnBlock: 鍥哄畾琛屾暟鐨勫垪鏁版嵁鍧楋紙濡?1024 琛岋級
///   姣忎釜鍧楀寘鍚? null_bitmap + data_buffer + zone_map + encoding

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// ========================================================================
// 鍒楁暟鎹被鍨?// ========================================================================

/// 鍒楀€肩被鍨?#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ColumnValue {
    Int64(i64),
    Float64(f64),
    String(String),
    Bool(bool),
    Null,
}

impl ColumnValue {
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            ColumnValue::Int64(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            ColumnValue::Float64(v) => Some(*v),
            ColumnValue::Int64(v) => Some(*v as f64),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            ColumnValue::String(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            ColumnValue::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, ColumnValue::Null)
    }
}

/// 鍒楃被鍨嬫灇涓?#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ColumnType {
    Int64,
    Float64,
    String,
    Bool,
}

// ========================================================================
// 鍘嬬缉缂栫爜
// ========================================================================

/// 杞婚噺鍘嬬缉缂栫爜绫诲瀷锛圠3 鏍稿績鎬濇兂锛氳嚜閫傚簲鍘嬬缉锛?#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Encoding {
    /// 鏃犲帇缂╋紙鍘熷鏁版嵁锛?    Plain,
    /// Bit-Packing锛氱敤鏇村皯浣嶅瓨鍌ㄦ暣鏁帮紙L3 SLAP Vertical 绠€鍖栵級
    BitPacked { bit_width: u8 },
    /// Run-Length Encoding锛氳繛缁浉鍚屽€煎帇缂?    RLE { runs: usize },
    /// Dictionary Encoding锛氬瓧绗︿覆鍘婚噸
    Dictionary { dict_size: usize },
}

// ========================================================================
// Zone Map 鈥?鍒楃骇缁熻
// ========================================================================

/// Zone Map锛氬垪鍧楃殑 min/max 缁熻淇℃伅锛圠3 + Parquet 鍏辨湁浼樺寲锛?#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZoneMap {
    pub min: ColumnValue,
    pub max: ColumnValue,
    pub null_count: usize,
    pub distinct_count: usize,
}

impl ZoneMap {
    /// 妫€鏌ユ槸鍚﹀彲鑳藉寘鍚寚瀹氬€?    pub fn may_contain(&self, value: &ColumnValue) -> bool {
        if self.null_count > 0 && value.is_null() {
            return true;
        }
        // 绠€鍖栨瘮杈冿細浠呮敮鎸佹暟鍊肩被鍨?        if let (Some(v), Some(min)) = (value.as_f64(), self.min.as_f64()) {
            if let Some(max) = self.max.as_f64() {
                return v >= min && v <= max;
            }
        }
        true // 淇濆畧浼拌
    }

    /// 妫€鏌ユ槸鍚︿笌鑼冨洿鏈変氦闆?    pub fn overlaps_range(&self, low: &ColumnValue, high: &ColumnValue) -> bool {
        if let (Some(lo), Some(hi)) = (low.as_f64(), high.as_f64()) {
            if let (Some(min), Some(max)) = (self.min.as_f64(), self.max.as_f64()) {
                return min <= hi && max >= lo;
            }
        }
        true
    }
}

// ========================================================================
// 鍒楀潡 (Column Block)
// ========================================================================

/// 榛樿鍧楄鏁?pub const BLOCK_SIZE: usize = 1024;

/// 鍒楀潡 鈥?鍥哄畾琛屾暟鐨勫垪鏁版嵁瀛樺偍鍗曞厓
#[derive(Clone)]
pub struct ColumnBlock {
    /// 鏁版嵁
    pub data: Vec<ColumnValue>,
    /// Null 浣嶅浘
    pub null_bitmap: Vec<bool>,
    /// Zone Map
    pub zone_map: Option<ZoneMap>,
    /// 缂栫爜绫诲瀷
    pub encoding: Encoding,
    /// 琛屾暟
    pub row_count: usize,
}

impl ColumnBlock {
    pub fn new() -> Self {
        ColumnBlock {
            data: Vec::with_capacity(BLOCK_SIZE),
            null_bitmap: Vec::with_capacity(BLOCK_SIZE),
            zone_map: None,
            encoding: Encoding::Plain,
            row_count: 0,
        }
    }

    /// 杩藉姞涓€琛?    pub fn push(&mut self, value: ColumnValue) {
        let is_null = value.is_null();
        self.null_bitmap.push(is_null);
        self.data.push(value);
        self.row_count += 1;
    }

    /// 鏄惁宸叉弧
    pub fn is_full(&self) -> bool {
        self.row_count >= BLOCK_SIZE
    }

    /// 璁＄畻 Zone Map
    pub fn compute_zone_map(&mut self) {
        if self.data.is_empty() {
            return;
        }

        let mut null_count = 0;
        let mut min_val: Option<ColumnValue> = None;
        let mut max_val: Option<ColumnValue> = None;
        let mut distinct: std::collections::HashSet<String> = std::collections::HashSet::new();

        for (i, val) in self.data.iter().enumerate() {
            if self.null_bitmap[i] {
                null_count += 1;
                continue;
            }
            distinct.insert(format!("{:?}", val));

            match (&min_val, &max_val) {
                (None, None) => {
                    min_val = Some(val.clone());
                    max_val = Some(val.clone());
                }
                (Some(min), Some(max)) => {
                    if compare_values(val, min) == std::cmp::Ordering::Less {
                        min_val = Some(val.clone());
                    }
                    if compare_values(val, max) == std::cmp::Ordering::Greater {
                        max_val = Some(val.clone());
                    }
                }
                _ => {}
            }
        }

        if let (Some(min), Some(max)) = (min_val, max_val) {
            self.zone_map = Some(ZoneMap {
                min,
                max,
                null_count,
                distinct_count: distinct.len(),
            });
        }
    }

    /// 鑷姩閫夋嫨鏈€浼樼紪鐮?    pub fn auto_encode(&mut self) {
        if self.data.is_empty() {
            return;
        }

        // 妫€鏌ユ槸鍚﹂€傚悎 RLE锛堣繛缁浉鍚屽€煎锛?        let mut runs = 1;
        for i in 1..self.data.len() {
            if self.null_bitmap[i] || self.null_bitmap[i - 1] {
                continue;
            }
            if !values_equal(&self.data[i], &self.data[i - 1]) {
                runs += 1;
            }
        }
        let rle_ratio = runs as f64 / self.data.len() as f64;
        if rle_ratio < 0.3 {
            self.encoding = Encoding::RLE { runs };
            return;
        }

        // 妫€鏌ユ槸鍚﹂€傚悎 Dictionary锛堝瓧绗︿覆鍘婚噸锛?        let mut seen = std::collections::HashSet::new();
        let mut string_count = 0;
        for (i, val) in self.data.iter().enumerate() {
            if self.null_bitmap[i] {
                continue;
            }
            if let ColumnValue::String(s) = val {
                string_count += 1;
                seen.insert(s.as_str());
            }
        }
        if string_count > 0 && seen.len() < string_count / 2 {
            self.encoding = Encoding::Dictionary { dict_size: seen.len() };
            return;
        }

        // 妫€鏌ユ槸鍚﹂€傚悎 Bit-Packing锛堟暣鏁拌寖鍥村皬锛?        let mut int_min = i64::MAX;
        let mut int_max = i64::MIN;
        let mut int_count = 0;
        for (i, val) in self.data.iter().enumerate() {
            if self.null_bitmap[i] {
                continue;
            }
            if let ColumnValue::Int64(v) = val {
                int_min = int_min.min(*v);
                int_max = int_max.max(*v);
                int_count += 1;
            }
        }
        if int_count > 0 {
            let range = (int_max - int_max.min(int_min)) as u64;
            let bit_width = if range == 0 { 1 } else { 64 - range.leading_zeros() as u8 };
            if bit_width < 56 {
                self.encoding = Encoding::BitPacked { bit_width };
                return;
            }
        }

        self.encoding = Encoding::Plain;
    }

    /// 鑾峰彇鎸囧畾琛?    pub fn get(&self, row: usize) -> Option<&ColumnValue> {
        if row < self.data.len() {
            Some(&self.data[row])
        } else {
            None
        }
    }

    /// 鍚戦噺鍖栨壂鎻忥細鎵归噺鑾峰彇鎸囧畾琛岃寖鍥?    pub fn scan_range(&self, start: usize, end: usize) -> Vec<(usize, &ColumnValue)> {
        self.data[start..end.min(self.data.len())]
            .iter()
            .enumerate()
            .map(|(i, v)| (start + i, v))
            .collect()
    }

    /// 鍚戦噺鍖栬繃婊わ細杩斿洖婊¤冻璋撹瘝鐨勮鍙?    pub fn filter<F>(&self, predicate: F) -> Vec<usize>
    where
        F: Fn(&ColumnValue) -> bool,
    {
        self.data
            .iter()
            .enumerate()
            .filter(|(_, v)| predicate(v))
            .map(|(i, _)| i)
            .collect()
    }
}

/// 姣旇緝涓や釜 ColumnValue
fn compare_values(a: &ColumnValue, b: &ColumnValue) -> std::cmp::Ordering {
    match (a, b) {
        (ColumnValue::Int64(x), ColumnValue::Int64(y)) => x.cmp(y),
        (ColumnValue::Float64(x), ColumnValue::Float64(y)) => x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal),
        (ColumnValue::String(x), ColumnValue::String(y)) => x.cmp(y),
        (ColumnValue::Bool(x), ColumnValue::Bool(y)) => x.cmp(y),
        _ => std::cmp::Ordering::Equal,
    }
}

/// 鍒ゆ柇涓や釜 ColumnValue 鏄惁鐩哥瓑
fn values_equal(a: &ColumnValue, b: &ColumnValue) -> bool {
    match (a, b) {
        (ColumnValue::Int64(x), ColumnValue::Int64(y)) => x == y,
        (ColumnValue::Float64(x), ColumnValue::Float64(y)) => x == y,
        (ColumnValue::String(x), ColumnValue::String(y)) => x == y,
        (ColumnValue::Bool(x), ColumnValue::Bool(y)) => x == y,
        (ColumnValue::Null, ColumnValue::Null) => true,
        _ => false,
    }
}

// ========================================================================
// 鍒楀瓨鍌ㄨ〃 (Columnar Table)
// ========================================================================

/// 鍒楀瓨琛ㄥ畾涔?#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnarSchema {
    pub table_name: String,
    pub columns: Vec<ColumnDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: String,
    pub col_type: ColumnType,
    pub nullable: bool,
}

/// 鍒楀瓨琛?pub struct ColumnarTable {
    pub schema: ColumnarSchema,
    /// 鍒楀悕 鈫?鍒楀潡鍒楄〃
    columns: HashMap<String, Vec<ColumnBlock>>,
    /// 褰撳墠琛屾暟
    row_count: usize,
}

impl ColumnarTable {
    pub fn new(schema: ColumnarSchema) -> Self {
        let mut columns = HashMap::new();
        for col in &schema.columns {
            columns.entry(col.name.clone()).or_insert_with(|| vec![ColumnBlock::new()]);
        }
        ColumnarTable {
            schema,
            columns,
            row_count: 0,
        }
    }

    /// 鎻掑叆涓€琛?    pub fn insert_row(&mut self, row: HashMap<String, ColumnValue>) {
        for col_def in &self.schema.columns {
            let value = row.get(&col_def.name).cloned().unwrap_or(ColumnValue::Null);
            let blocks = self.columns.get_mut(&col_def.name).unwrap();

            // 濡傛灉鏈€鍚庝竴涓潡婊′簡锛屽垱寤烘柊鍧?            if blocks.last().map(|b| b.is_full()).unwrap_or(true) {
                blocks.push(ColumnBlock::new());
            }

            blocks.last_mut().unwrap().push(value);
        }
        self.row_count += 1;
    }

    /// 鎵归噺鎻掑叆
    pub fn insert_batch(&mut self, rows: Vec<HashMap<String, ColumnValue>>) {
        for row in rows {
            self.insert_row(row);
        }
    }

    /// 鑾峰彇鎸囧畾鍒楃殑鍊?    pub fn get_column(&self, col_name: &str) -> Option<&Vec<ColumnBlock>> {
        self.columns.get(col_name)
    }

    /// 鑾峰彇鎸囧畾琛岀殑鎵€鏈夊垪鍊?    pub fn get_row(&self, row_idx: usize) -> Option<HashMap<String, ColumnValue>> {
        if row_idx >= self.row_count {
            return None;
        }
        let block_idx = row_idx / BLOCK_SIZE;
        let offset = row_idx % BLOCK_SIZE;

        let mut result = HashMap::new();
        for col_def in &self.schema.columns {
            if let Some(blocks) = self.columns.get(&col_def.name) {
                if let Some(block) = blocks.get(block_idx) {
                    if let Some(value) = block.get(offset) {
                        result.insert(col_def.name.clone(), value.clone());
                        continue;
                    }
                }
            }
            result.insert(col_def.name.clone(), ColumnValue::Null);
        }
        Some(result)
    }

    /// 鍚戦噺鍖栧垪鎵弿锛氭壂鎻忔寚瀹氬垪鐨勬墍鏈夋暟鎹?    pub fn scan_column(&self, col_name: &str) -> Vec<ColumnValue> {
        if let Some(blocks) = self.columns.get(col_name) {
            blocks.iter().flat_map(|b| b.data.iter().cloned()).collect()
        } else {
            vec![]
        }
    }

    /// 鍚戦噺鍖栬繃婊ゆ壂鎻忥細杩斿洖婊¤冻鏉′欢鐨勮鍙?    pub fn filter_scan<F>(&self, col_name: &str, predicate: F) -> Vec<usize>
    where
        F: Fn(&ColumnValue) -> bool,
    {
        if let Some(blocks) = self.columns.get(col_name) {
            let mut result = Vec::new();
            let mut base = 0usize;
            for block in blocks {
                // Zone Map 鍓灊
                if let Some(ref zm) = block.zone_map {
                    // 涓嶈兘鐩存帴鐢ㄨ皳璇嶅壀鏋?Zone Map锛堣皳璇嶆槸浠绘剰鍑芥暟锛?                    // 浣嗗浜庤寖鍥存煡璇㈠彲浠ユ彁鍓嶅垽鏂?                    let _ = zm;
                }
                for (i, val) in block.data.iter().enumerate() {
                    if predicate(val) {
                        result.push(base + i);
                    }
                }
                base += block.row_count;
            }
            result
        } else {
            vec![]
        }
    }

    /// 澶氬垪鑱斿悎杩囨护
    pub fn multi_column_filter(
        &self,
        filters: &[(String, Box<dyn Fn(&ColumnValue) -> bool>)],
    ) -> Vec<usize> {
        if filters.is_empty() {
            return (0..self.row_count).collect();
        }

        // 閫愬垪杩囨护鍙栦氦闆?        let mut result: Option<Vec<usize>> = None;
        for (col_name, predicate) in filters {
            let matched = self.filter_scan(col_name, |v| predicate(v));
            result = Some(match result {
                None => matched,
                Some(prev) => {
                    let set: std::collections::HashSet<usize> = matched.into_iter().collect();
                    prev.into_iter().filter(|r| set.contains(r)).collect()
                }
            });
        }
        result.unwrap_or_default()
    }

    /// 鑱氬悎璁＄畻
    pub fn aggregate(&self, col_name: &str, agg: &Aggregation) -> Option<ColumnValue> {
        let values = self.scan_column(col_name);
        match agg {
            Aggregation::Count => Some(ColumnValue::Int64(values.len() as i64)),
            Aggregation::CountNonNull => {
                let count = values.iter().filter(|v| !v.is_null()).count();
                Some(ColumnValue::Int64(count as i64))
            }
            Aggregation::Sum => {
                let sum: f64 = values.iter().filter_map(|v| v.as_f64()).sum();
                Some(ColumnValue::Float64(sum))
            }
            Aggregation::Avg => {
                let nums: Vec<f64> = values.iter().filter_map(|v| v.as_f64()).collect();
                if nums.is_empty() {
                    None
                } else {
                    Some(ColumnValue::Float64(nums.iter().sum::<f64>() / nums.len() as f64))
                }
            }
            Aggregation::Min => {
                values.iter().filter(|v| !v.is_null()).min_by(|a, b| compare_values(a, b)).cloned()
            }
            Aggregation::Max => {
                values.iter().filter(|v| !v.is_null()).max_by(|a, b| compare_values(a, b)).cloned()
            }
            Aggregation::CountDistinct => {
                let distinct: std::collections::HashSet<String> = values
                    .iter()
                    .filter(|v| !v.is_null())
                    .map(|v| format!("{:?}", v))
                    .collect();
                Some(ColumnValue::Int64(distinct.len() as i64))
            }
        }
    }

    /// Finalize锛氳绠?Zone Map + 鑷姩缂栫爜
    pub fn finalize(&mut self) {
        for blocks in self.columns.values_mut() {
            for block in blocks.iter_mut() {
                block.compute_zone_map();
                block.auto_encode();
            }
        }
    }

    /// 琛屾暟
    pub fn row_count(&self) -> usize {
        self.row_count
    }

    /// 鍒楃粺璁?    pub fn column_stats(&self, col_name: &str) -> Vec<BlockStats> {
        if let Some(blocks) = self.columns.get(col_name) {
            blocks.iter().map(|b| BlockStats {
                row_count: b.row_count,
                encoding: b.encoding.clone(),
                zone_map: b.zone_map.clone(),
            }).collect()
        } else {
            vec![]
        }
    }
}

/// 鑱氬悎绫诲瀷
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Aggregation {
    Count,
    CountNonNull,
    Sum,
    Avg,
    Min,
    Max,
    CountDistinct,
}

/// 鍧楃粺璁′俊鎭?#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockStats {
    pub row_count: usize,
    pub encoding: Encoding,
    pub zone_map: Option<ZoneMap>,
}

// ========================================================================
// 鍒楀瓨绠＄悊鍣?// ========================================================================

pub struct ColumnarManager {
    tables: HashMap<String, ColumnarTable>,
}

impl ColumnarManager {
    pub fn new() -> Self {
        ColumnarManager {
            tables: HashMap::new(),
        }
    }

    pub fn create_table(&mut self, schema: ColumnarSchema) -> &mut ColumnarTable {
        let name = schema.table_name.clone();
        self.tables.entry(name.clone()).or_insert_with(|| ColumnarTable::new(schema))
    }

    pub fn get_table(&self, name: &str) -> Option<&ColumnarTable> {
        self.tables.get(name)
    }

    pub fn get_table_mut(&mut self, name: &str) -> Option<&mut ColumnarTable> {
        self.tables.get_mut(name)
    }

    pub fn list_tables(&self) -> Vec<&str> {
        self.tables.keys().map(|s| s.as_str()).collect()
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_schema(table: &str) -> ColumnarSchema {
        ColumnarSchema {
            table_name: table.into(),
            columns: vec![
                ColumnDef { name: "id".into(), col_type: ColumnType::Int64, nullable: false },
                ColumnDef { name: "name".into(), col_type: ColumnType::String, nullable: true },
                ColumnDef { name: "score".into(), col_type: ColumnType::Float64, nullable: true },
                ColumnDef { name: "active".into(), col_type: ColumnType::Bool, nullable: true },
            ],
        }
    }

    fn insert_test_data(table: &mut ColumnarTable, n: usize) {
        for i in 0..n {
            let mut row = HashMap::new();
            row.insert("id".into(), ColumnValue::Int64(i as i64));
            row.insert("name".into(), ColumnValue::String(format!("user_{}", i)));
            row.insert("score".into(), ColumnValue::Float64(i as f64 * 1.5));
            row.insert("active".into(), ColumnValue::Bool(i % 2 == 0));
            table.insert_row(row);
        }
    }

    #[test]
    fn test_column_value_types() {
        let v = ColumnValue::Int64(42);
        assert_eq!(v.as_i64(), Some(42));
        assert!(v.as_str().is_none());

        let v = ColumnValue::String("hello".into());
        assert_eq!(v.as_str(), Some("hello"));

        assert!(ColumnValue::Null.is_null());
    }

    #[test]
    fn test_insert_and_scan() {
        let mut table = ColumnarTable::new(make_schema("test"));
        insert_test_data(&mut table, 100);

        let ids = table.scan_column("id");
        assert_eq!(ids.len(), 100);
        assert_eq!(ids[0], ColumnValue::Int64(0));
        assert_eq!(ids[99], ColumnValue::Int64(99));
    }

    #[test]
    fn test_get_row() {
        let mut table = ColumnarTable::new(make_schema("test"));
        insert_test_data(&mut table, 10);

        let row = table.get_row(5).unwrap();
        assert_eq!(row.get("id").unwrap().as_i64(), Some(5));
        assert_eq!(row.get("name").unwrap().as_str(), Some("user_5"));
    }

    #[test]
    fn test_get_row_out_of_bounds() {
        let mut table = ColumnarTable::new(make_schema("test"));
        insert_test_data(&mut table, 5);
        assert!(table.get_row(10).is_none());
    }

    #[test]
    fn test_filter_scan() {
        let mut table = ColumnarTable::new(make_schema("test"));
        insert_test_data(&mut table, 100);

        let filtered = table.filter_scan("id", |v| {
            if let Some(n) = v.as_i64() { n >= 50 } else { false }
        });
        assert_eq!(filtered.len(), 50);
        assert_eq!(filtered[0], 50);
    }

    #[test]
    fn test_aggregate_count() {
        let mut table = ColumnarTable::new(make_schema("test"));
        insert_test_data(&mut table, 50);

        let count = table.aggregate("id", &Aggregation::Count).unwrap();
        assert_eq!(count.as_i64(), Some(50));
    }

    #[test]
    fn test_aggregate_sum() {
        let mut table = ColumnarTable::new(make_schema("test"));
        insert_test_data(&mut table, 10);

        let sum = table.aggregate("id", &Aggregation::Sum).unwrap();
        assert_eq!(sum.as_f64(), Some(45.0)); // 0+1+...+9
    }

    #[test]
    fn test_aggregate_avg() {
        let mut table = ColumnarTable::new(make_schema("test"));
        insert_test_data(&mut table, 10);

        let avg = table.aggregate("id", &Aggregation::Avg).unwrap();
        assert_eq!(avg.as_f64(), Some(4.5));
    }

    #[test]
    fn test_aggregate_min_max() {
        let mut table = ColumnarTable::new(make_schema("test"));
        insert_test_data(&mut table, 100);

        let min = table.aggregate("score", &Aggregation::Min).unwrap();
        assert_eq!(min.as_f64(), Some(0.0));

        let max = table.aggregate("score", &Aggregation::Max).unwrap();
        assert_eq!(max.as_f64(), Some(148.5));
    }

    #[test]
    fn test_aggregate_count_distinct() {
        let mut table = ColumnarTable::new(make_schema("test"));
        insert_test_data(&mut table, 10);

        let distinct = table.aggregate("active", &Aggregation::CountDistinct).unwrap();
        assert_eq!(distinct.as_i64(), Some(2)); // true + false
    }

    #[test]
    fn test_zone_map() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::Int64(10));
        block.push(ColumnValue::Int64(20));
        block.push(ColumnValue::Int64(30));
        block.compute_zone_map();

        let zm = block.zone_map.as_ref().unwrap();
        assert_eq!(zm.min, ColumnValue::Int64(10));
        assert_eq!(zm.max, ColumnValue::Int64(30));
        assert_eq!(zm.null_count, 0);
        assert_eq!(zm.distinct_count, 3);
    }

    #[test]
    fn test_zone_map_with_nulls() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::Int64(5));
        block.push(ColumnValue::Null);
        block.push(ColumnValue::Int64(15));
        block.compute_zone_map();

        let zm = block.zone_map.as_ref().unwrap();
        assert_eq!(zm.null_count, 1);
        assert_eq!(zm.distinct_count, 2); // Int64(5) + Int64(15)
    }

    #[test]
    fn test_zone_map_range_check() {
        let mut block = ColumnBlock::new();
        block.push(ColumnValue::Int64(10));
        block.push(ColumnValue::Int64(50));
        block.compute_zone_map();

        let zm = block.zone_map.as_ref().unwrap();
        assert!(zm.overlaps_range(&ColumnValue::Int64(40), &ColumnValue::Int64(60)));
        assert!(!zm.overlaps_range(&ColumnValue::Int64(60), &ColumnValue::Int64(100)));
    }

    #[test]
    fn test_auto_encoding_rle() {
        let mut block = ColumnBlock::new();
        // 澶ч噺閲嶅鍊?鈫?搴旈€?RLE
        for _ in 0..100 {
            block.push(ColumnValue::Int64(42));
        }
        block.auto_encode();
        assert!(matches!(block.encoding, Encoding::RLE { .. }));
    }

    #[test]
    fn test_auto_encoding_plain() {
        let mut block = ColumnBlock::new();
        // 姣忎釜鍊间笉鍚?鈫?搴旈€?Plain
        for i in 0..100 {
            block.push(ColumnValue::Int64(i));
        }
        block.auto_encode();
        assert!(matches!(block.encoding, Encoding::Plain | Encoding::BitPacked { .. }));
    }

    #[test]
    fn test_auto_encoding_dictionary() {
        let mut block = ColumnBlock::new();
        // 灏戦噺涓嶅悓瀛楃涓插ぇ閲忛噸澶?鈫?搴旈€?Dictionary
        let words = ["hello", "world", "test"];
        for i in 0..100 {
            block.push(ColumnValue::String(words[i % 3].into()));
        }
        block.auto_encode();
        assert!(matches!(block.encoding, Encoding::Dictionary { .. }));
    }

    #[test]
    fn test_multi_block_data() {
        let mut table = ColumnarTable::new(make_schema("test"));
        // 鎻掑叆瓒呰繃 BLOCK_SIZE 鐨勬暟鎹?        insert_test_data(&mut table, BLOCK_SIZE + 100);

        assert_eq!(table.row_count(), BLOCK_SIZE + 100);

        // 楠岃瘉璺ㄥ潡璇诲彇
        let row = table.get_row(BLOCK_SIZE + 50).unwrap();
        assert_eq!(row.get("id").unwrap().as_i64(), Some((BLOCK_SIZE + 50) as i64));
    }

    #[test]
    fn test_finalize() {
        let mut table = ColumnarTable::new(make_schema("test"));
        insert_test_data(&mut table, 50);
        table.finalize();

        let stats = table.column_stats("id");
        assert!(!stats.is_empty());
        assert!(stats[0].zone_map.is_some());
    }

    #[test]
    fn test_columnar_manager() {
        let mut mgr = ColumnarManager::new();
        mgr.create_table(make_schema("users"));
        {
            let table = mgr.get_table_mut("users").unwrap();
            insert_test_data(table, 10);
        }

        assert!(mgr.list_tables().contains(&"users"));
        let table = mgr.get_table("users").unwrap();
        assert_eq!(table.row_count(), 10);
    }

    #[test]
    fn test_null_handling() {
        let mut table = ColumnarTable::new(ColumnarSchema {
            table_name: "nullable".into(),
            columns: vec![
                ColumnDef { name: "val".into(), col_type: ColumnType::Int64, nullable: true },
            ],
        });
        table.insert_row(HashMap::from([("val".into(), ColumnValue::Int64(10))]));
        table.insert_row(HashMap::from([("val".into(), ColumnValue::Null)]));
        table.insert_row(HashMap::from([("val".into(), ColumnValue::Int64(30))]));

        let count = table.aggregate("val", &Aggregation::CountNonNull).unwrap();
        assert_eq!(count.as_i64(), Some(2));
    }

    #[test]
    fn test_filter_bool_column() {
        let mut table = ColumnarTable::new(make_schema("test"));
        insert_test_data(&mut table, 10);

        let active_rows = table.filter_scan("active", |v| {
            v.as_bool().unwrap_or(false)
        });
        assert_eq!(active_rows.len(), 5); // 0, 2, 4, 6, 8
    }

    #[test]
    fn test_batch_insert() {
        let mut table = ColumnarTable::new(make_schema("test"));
        let rows: Vec<HashMap<String, ColumnValue>> = (0..50).map(|i| {
            HashMap::from([
                ("id".into(), ColumnValue::Int64(i)),
                ("name".into(), ColumnValue::String(format!("batch_{}", i))),
                ("score".into(), ColumnValue::Float64(i as f64)),
                ("active".into(), ColumnValue::Bool(true)),
            ])
        }).collect();
        table.insert_batch(rows);
        assert_eq!(table.row_count(), 50);
    }

    #[test]
    fn test_block_stats() {
        let mut table = ColumnarTable::new(make_schema("test"));
        insert_test_data(&mut table, 50);
        table.finalize();

        let stats = table.column_stats("score");
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].row_count, 50);
        assert!(stats[0].zone_map.is_some());
    }
}
