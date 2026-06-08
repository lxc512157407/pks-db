/// PAX (Partition Attributes Across) 存储引擎
///
/// 写时按行追加（快），攒满 1024 行后旋转成列存（~20µs），
/// 读时按列扫描（快），支持列裁剪 + 行裁剪 + 延迟物化。
///
/// 核心思想：
///   - 写入: Row → PaxBuffer (行缓冲，Vec::push)
///   - 旋转: PaxBuffer → ColumnBlock × N 列 (一次性转换)
///   - 点查: key → (block_id, offset) → 每列读一个值 → 组装 Row
///   - 全扫: 只读目标列 + zone_map 跳过不匹配块 → 延迟物化
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::error::{PksError, PksResult};
use crate::storage::columnar_store::{ColumnBlock, ColumnValue, ZoneMap, BLOCK_SIZE};
use crate::storage::pks_backend::{CompactValue, Row, SmallStr, StorageBackend, Transaction};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};

// ========================================================================
// PaxBlock — 一个 PAX 块（1024 行，列式存储）
// ========================================================================

/// PAX 块：行旋转后的列式存储单元
struct PaxBlock {
    /// 主键数组 [block 内的 key]
    keys: Vec<i64>,
    /// 每列一个 ColumnBlock，按 field_index 索引
    columns: Vec<ColumnBlock>,
    /// 删除标记（true = 已删除）
    deleted: Vec<bool>,
    /// 行数
    row_count: usize,
}

impl PaxBlock {
    fn new(num_columns: usize) -> Self {
        PaxBlock {
            keys: Vec::with_capacity(BLOCK_SIZE),
            columns: (0..num_columns).map(|_| ColumnBlock::new()).collect(),
            deleted: vec![false; BLOCK_SIZE],
            row_count: 0,
        }
    }

    /// 从行缓冲区旋转生成 PaxBlock
    fn rotate_from_rows(rows: &[(i64, HashMap<String, Value>)], field_names: &[String]) -> Self {
        let num_rows = rows.len();
        let num_cols = field_names.len();
        let mut block = PaxBlock::new(num_cols);
        block.row_count = num_rows;

        // 初始化列
        block.keys = rows.iter().map(|(k, _)| *k).collect();
        block.deleted = vec![false; num_rows];

        // 按列拆分
        for (col_idx, field_name) in field_names.iter().enumerate() {
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;

            for (_, values) in rows.iter() {
                let cv = match values.get(field_name) {
                    Some(v) => json_to_column_value(v),
                    None => ColumnValue::Null,
                };
                let is_null = cv.is_null();
                col.data.push(cv);
                col.null_bitmap.push(is_null);
            }

            // 计算 zone_map
            col.zone_map = Some(compute_zone_map(&col.data));
        }

        block
    }

    /// 批量扫描：按列顺序读取，最后旋转成行（cache 友好）
    fn scan_rows(&self, field_names: &[String]) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.row_count);
        let num_cols = field_names.len();

        // Phase 1: 按列顺序读取（顺序访问，cache 友好）
        let mut col_data: Vec<Vec<CompactValue>> = Vec::with_capacity(num_cols);
        for col_idx in 0..num_cols {
            let mut vals = Vec::with_capacity(self.row_count);
            if col_idx < self.columns.len() {
                for offset in 0..self.row_count {
                    vals.push(column_value_to_compact(&self.columns[col_idx].data[offset]));
                }
            } else {
                vals.resize(self.row_count, CompactValue::Null);
            }
            col_data.push(vals);
        }

        // Phase 2: 旋转成行
        let field_names_arc = Arc::new(field_names.to_vec());
        for offset in 0..self.row_count {
            if self.deleted[offset] {
                continue;
            }
            let mut values = smallvec::smallvec![];
            for col_idx in 0..num_cols {
                values.push(col_data[col_idx][offset].clone());
            }
            rows.push(Row {
                key: self.keys[offset],
                field_names: Arc::clone(&field_names_arc),
                values,
            });
        }

        rows
    }

    /// 批量投影扫描：只读目标列，按列顺序读取后旋转
    fn scan_rows_projected(&self, col_indices: &[usize], proj_fields: &[String]) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.row_count);
        let num_proj = col_indices.len();

        // Phase 1: 按列顺序读取目标列
        let mut col_data: Vec<Vec<CompactValue>> = Vec::with_capacity(num_proj);
        for &col_idx in col_indices {
            let mut vals = Vec::with_capacity(self.row_count);
            if col_idx < self.columns.len() {
                for offset in 0..self.row_count {
                    vals.push(column_value_to_compact(&self.columns[col_idx].data[offset]));
                }
            } else {
                vals.resize(self.row_count, CompactValue::Null);
            }
            col_data.push(vals);
        }

        // Phase 2: 旋转成行
        let field_names_arc = Arc::new(proj_fields.to_vec());
        for offset in 0..self.row_count {
            if self.deleted[offset] {
                continue;
            }
            let mut values = smallvec::smallvec![];
            for i in 0..num_proj {
                values.push(col_data[i][offset].clone());
            }
            rows.push(Row {
                key: self.keys[offset],
                field_names: Arc::clone(&field_names_arc),
                values,
            });
        }

        rows
    }

    /// 点查：从指定行读取所有列，组装成 Row
    fn get_row(&self, offset: usize, field_names: &[String]) -> Option<Row> {
        if offset >= self.row_count || self.deleted[offset] {
            return None;
        }
        let key = self.keys[offset];
        let mut values = smallvec::smallvec![];
        for (col_idx, _fname) in field_names.iter().enumerate() {
            let cv = if col_idx < self.columns.len() && offset < self.columns[col_idx].data.len() {
                column_value_to_compact(&self.columns[col_idx].data[offset])
            } else {
                CompactValue::Null
            };
            values.push(cv);
        }
        Some(Row {
            key,
            field_names: Arc::new(field_names.to_vec()),
            values,
        })
    }
}

// ========================================================================
// PaxTable — 一张表的 PAX 存储
// ========================================================================

struct PaxTable {
    /// 表 schema
    field_names: Vec<String>,
    /// field_name → field_index 映射
    field_index: HashMap<String, usize>,
    /// 已旋转的列式块
    blocks: Vec<PaxBlock>,
    /// 写缓冲区（行格式，攒满后旋转）
    buffer: Vec<(i64, HashMap<String, Value>)>,
    /// key → (block_idx, row_offset) 索引
    key_index: HashMap<i64, (usize, usize)>,
    /// 总行数（含已删除）
    total_rows: usize,
}

impl PaxTable {
    fn new(entity: &EntityDef) -> Self {
        let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
        let field_index: HashMap<String, usize> = field_names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), i))
            .collect();
        PaxTable {
            field_names,
            field_index,
            blocks: Vec::new(),
            buffer: Vec::with_capacity(BLOCK_SIZE),
            key_index: HashMap::new(),
            total_rows: 0,
        }
    }

    /// 写入一行到缓冲区，满则旋转
    fn insert_row(&mut self, key: i64, values: HashMap<String, Value>) {
        self.buffer.push((key, values));

        if self.buffer.len() >= BLOCK_SIZE {
            self.flush_buffer();
        }
    }

    /// 旋转缓冲区 → 列式块
    fn flush_buffer(&mut self) {
        if self.buffer.is_empty() {
            return;
        }

        let block_idx = self.blocks.len();
        let block = PaxBlock::rotate_from_rows(&self.buffer, &self.field_names);

        // 建立 key 索引
        for (offset, &key) in block.keys.iter().enumerate() {
            self.key_index.insert(key, (block_idx, offset));
        }

        self.total_rows += block.row_count;
        self.blocks.push(block);
        self.buffer.clear();
    }

    /// 点查
    fn get(&self, key: i64) -> Option<Row> {
        // 先查缓冲区（未旋转的行）
        for (k, values) in self.buffer.iter().rev() {
            if *k == key {
                let row = values_to_row(key, values, &self.field_names);
                return Some(row);
            }
        }

        // 再查列式块
        if let Some(&(block_idx, offset)) = self.key_index.get(&key) {
            if let Some(block) = self.blocks.get(block_idx) {
                return block.get_row(offset, &self.field_names);
            }
        }

        None
    }

    /// 更新一行
    fn update_row(&mut self, key: i64, updates: &HashMap<String, Value>) -> bool {
        // 先刷新缓冲区确保数据在列式块中
        self.flush_buffer();

        if let Some(&(block_idx, offset)) = self.key_index.get(&key) {
            if let Some(block) = self.blocks.get_mut(block_idx) {
                if offset < block.row_count && !block.deleted[offset] {
                    // 更新每个列的值
                    for (field_name, new_value) in updates {
                        if let Some(&col_idx) = self.field_index.get(field_name) {
                            if col_idx < block.columns.len() {
                                let col = &mut block.columns[col_idx];
                                let cv = json_to_column_value(new_value);
                                if offset < col.data.len() {
                                    col.data[offset] = cv;
                                    col.null_bitmap[offset] = col.data[offset].is_null();
                                    // 重新计算 zone_map
                                    col.zone_map = Some(compute_zone_map(&col.data));
                                }
                            }
                        }
                    }
                    return true;
                }
            }
        }
        false
    }

    /// 删除一行
    fn delete_row(&mut self, key: i64) -> bool {
        // 先刷新缓冲区
        self.flush_buffer();

        if let Some(&(block_idx, offset)) = self.key_index.get(&key) {
            if let Some(block) = self.blocks.get_mut(block_idx) {
                if offset < block.row_count && !block.deleted[offset] {
                    block.deleted[offset] = true;
                    self.key_index.remove(&key);
                    return true;
                }
            }
        }
        false
    }

    /// 全扫描 — 按列顺序读取后旋转（cache 友好）
    fn scan_all(&self) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.total_rows);

        // 扫描已旋转的列式块（批量按列读取 + 旋转）
        for block in &self.blocks {
            rows.extend(block.scan_rows(&self.field_names));
        }

        // 扫描缓冲区
        for (key, values) in &self.buffer {
            rows.push(values_to_row(*key, values, &self.field_names));
        }

        rows
    }

    /// 投影扫描 — 只读需要的列，按列顺序读取后旋转（列裁剪 + cache 友好）
    fn scan_projected(&self, fields: &[String]) -> Vec<Row> {
        if fields.is_empty() {
            return self.scan_all();
        }

        // 找出需要读取的列索引
        let col_indices: Vec<usize> = fields
            .iter()
            .filter_map(|f| self.field_index.get(f).copied())
            .collect();

        let mut rows = Vec::with_capacity(self.total_rows);

        // 列式块：批量按列读取 + 旋转
        for block in &self.blocks {
            rows.extend(block.scan_rows_projected(&col_indices, fields));
        }

        // 缓冲区：投影
        for (key, vals) in &self.buffer {
            let mut values = smallvec::smallvec![];
            for f in fields {
                let cv = match vals.get(f) {
                    Some(v) => CompactValue::from_json_value(v.clone()),
                    None => CompactValue::Null,
                };
                values.push(cv);
            }
            rows.push(Row {
                key: *key,
                field_names: Arc::new(fields.to_vec()),
                values,
            });
        }

        rows
    }

    /// 过滤扫描 — zone_map 跳过 + 列级过滤 + 延迟物化
    fn scan_filtered(&self, filters: &HashMap<String, Value>) -> Vec<Row> {
        let mut rows = Vec::new();

        // 预计算过滤列索引
        let filter_cols: Vec<(usize, &str, ColumnValue)> = filters
            .iter()
            .filter_map(|(name, val)| {
                self.field_index
                    .get(name)
                    .map(|&idx| (idx, name.as_str(), json_to_column_value(val)))
            })
            .collect();

        for block in &self.blocks {
            // zone_map 裁剪：跳过整个块
            if !block_may_match(block, filters, &self.field_index) {
                continue;
            }

            // 列级过滤：只读过滤列，不组装完整 Row
            for offset in 0..block.row_count {
                if block.deleted[offset] {
                    continue;
                }

                // 检查过滤条件是否匹配
                let matched = filter_cols.iter().all(|(col_idx, _, filter_cv)| {
                    if *col_idx < block.columns.len() && offset < block.columns[*col_idx].data.len()
                    {
                        block.columns[*col_idx].data[offset] == *filter_cv
                    } else {
                        false
                    }
                });

                if matched {
                    // 延迟物化：匹配时才组装完整 Row
                    if let Some(row) = block.get_row(offset, &self.field_names) {
                        rows.push(row);
                    }
                }
            }
        }

        // 缓冲区也检查
        for (key, vals) in &self.buffer {
            let row = values_to_row(*key, vals, &self.field_names);
            if row_matches_filters(&row, filters) {
                rows.push(row);
            }
        }

        rows
    }
}

// ========================================================================
// PaxBackend — PAX 存储引擎
// ========================================================================

/// PAX 存储引擎
pub struct PaxBackend {
    tables: RwLock<HashMap<String, PaxTable>>,
}

impl PaxBackend {
    pub fn new() -> Self {
        PaxBackend {
            tables: RwLock::new(HashMap::new()),
        }
    }
}

impl StorageBackend for PaxBackend {
    fn open(&self, _path: &Path) -> PksResult<()> {
        Ok(())
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        tables.insert(entity.table_name.clone(), PaxTable::new(entity));
        Ok(())
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        t.insert_row(key, values);
        Ok(())
    }

    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        for (key, values) in rows {
            t.insert_row(*key, values.clone());
        }
        Ok(())
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        Ok(t.get(key).map(Arc::new))
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        t.update_row(key, &values);
        Ok(())
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;

        // 先刷新缓冲区
        t.flush_buffer();

        // 读取当前值
        if let Some(&(block_idx, offset)) = t.key_index.get(&key) {
            if let Some(block) = t.blocks.get_mut(block_idx) {
                if offset < block.row_count && !block.deleted[offset] {
                    // 应用原子操作（如 increment）
                    for (field_name, op_value) in atomic_data {
                        if let Some(&col_idx) = t.field_index.get(field_name) {
                            if col_idx < block.columns.len()
                                && offset < block.columns[col_idx].data.len()
                            {
                                let current = &block.columns[col_idx].data[offset];
                                let new_cv = apply_atomic_op(current, op_value);
                                block.columns[col_idx].data[offset] = new_cv;
                                block.columns[col_idx].null_bitmap[offset] = false;
                                block.columns[col_idx].zone_map =
                                    Some(compute_zone_map(&block.columns[col_idx].data));
                            }
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        t.delete_row(key);
        Ok(())
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        Ok(t.scan_all())
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        Ok(t.scan_projected(fields))
    }

    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        Ok(t.scan_filtered(filters))
    }

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        // PAX 的 scan_raw：将行序列化为 JSON 字节
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        let rows = t.scan_all();
        Ok(rows
            .into_iter()
            .map(|row| {
                let key = row.key;
                let map = row.into_hashmap();
                let bytes = serde_json::to_vec(&map).unwrap_or_default();
                (key, bytes)
            })
            .collect())
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        let all = t.scan_all();
        Ok(all
            .into_iter()
            .filter(|r| r.key >= start && r.key <= end)
            .collect())
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        // 刷新缓冲区以获得准确计数
        // 注意：这里需要可变借用，但 count 是不可变的
        // 返回已旋转的行数 + 缓冲区行数
        let rotated: usize = t
            .blocks
            .iter()
            .map(|b| b.row_count - b.deleted.iter().filter(|&&d| d).count())
            .sum();
        Ok((rotated + t.buffer.len()) as u64)
    }

    fn flush(&self) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        for (_, t) in tables.iter_mut() {
            t.flush_buffer();
        }
        Ok(())
    }

    fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        Ok(Transaction {
            txn_id: txn_id.to_string(),
            status: crate::storage::pks_backend::TransactionStatus::Active,
            snapshot: HashMap::new(),
        })
    }

    fn commit(&self, _txn_id: &str) -> PksResult<()> {
        Ok(())
    }

    fn rollback(&self, _txn_id: &str) -> PksResult<()> {
        Ok(())
    }
}

// ========================================================================
// 辅助函数
// ========================================================================

/// serde_json::Value → ColumnValue
fn json_to_column_value(v: &Value) -> ColumnValue {
    match v {
        Value::Null => ColumnValue::Null,
        Value::Bool(b) => ColumnValue::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                ColumnValue::Int64(i)
            } else if let Some(f) = n.as_f64() {
                ColumnValue::Float64(f)
            } else {
                ColumnValue::Null
            }
        }
        Value::String(s) => ColumnValue::String(s.clone()),
        _ => ColumnValue::String(serde_json::to_string(v).unwrap_or_default()),
    }
}

/// ColumnValue → CompactValue
fn column_value_to_compact(cv: &ColumnValue) -> CompactValue {
    match cv {
        ColumnValue::Null => CompactValue::Null,
        ColumnValue::Bool(b) => CompactValue::Bool(*b),
        ColumnValue::Int64(i) => CompactValue::I64(*i),
        ColumnValue::Float64(f) => CompactValue::F64(*f),
        ColumnValue::String(s) => {
            if let Some(ss) = SmallStr::new(s) {
                CompactValue::SmallStr(ss)
            } else {
                CompactValue::String(s.clone())
            }
        }
    }
}

/// ColumnValue → serde_json::Value
#[allow(dead_code)]
fn column_value_to_json(cv: &ColumnValue) -> Value {
    match cv {
        ColumnValue::Null => Value::Null,
        ColumnValue::Bool(b) => Value::Bool(*b),
        ColumnValue::Int64(i) => serde_json::json!(i),
        ColumnValue::Float64(f) => serde_json::json!(f),
        ColumnValue::String(s) => Value::String(s.clone()),
    }
}

/// HashMap<String, Value> → Row
fn values_to_row(key: i64, values: &HashMap<String, Value>, field_names: &[String]) -> Row {
    let mut row_values = smallvec::smallvec![];
    for fname in field_names {
        let cv = match values.get(fname) {
            Some(v) => CompactValue::from_json_value(v.clone()),
            None => CompactValue::Null,
        };
        row_values.push(cv);
    }
    Row {
        key,
        field_names: Arc::new(field_names.to_vec()),
        values: row_values,
    }
}

/// 计算列的 zone_map
fn compute_zone_map(data: &[ColumnValue]) -> ZoneMap {
    let mut min: Option<ColumnValue> = None;
    let mut max: Option<ColumnValue> = None;
    let mut null_count = 0;
    let mut seen = std::collections::HashSet::new();

    for v in data {
        if v.is_null() {
            null_count += 1;
            continue;
        }

        seen.insert(format!("{:?}", v));

        // 用 take 避免借用冲突
        let cur_min = min.take();
        let cur_max = max.take();

        match (cur_min, cur_max, v) {
            (None, None, _) => {
                min = Some(v.clone());
                max = Some(v.clone());
            }
            (
                Some(ColumnValue::Int64(m)),
                Some(ColumnValue::Int64(mx)),
                ColumnValue::Int64(val),
            ) => {
                min = Some(ColumnValue::Int64(m.min(*val)));
                max = Some(ColumnValue::Int64(mx.max(*val)));
            }
            (
                Some(ColumnValue::Float64(m)),
                Some(ColumnValue::Float64(mx)),
                ColumnValue::Float64(val),
            ) => {
                min = Some(ColumnValue::Float64(m.min(*val)));
                max = Some(ColumnValue::Float64(mx.max(*val)));
            }
            (
                Some(ColumnValue::String(m)),
                Some(ColumnValue::String(mx)),
                ColumnValue::String(val),
            ) => {
                min = Some(if val.as_str() < m.as_str() {
                    v.clone()
                } else {
                    ColumnValue::String(m)
                });
                max = Some(if val.as_str() > mx.as_str() {
                    v.clone()
                } else {
                    ColumnValue::String(mx)
                });
            }
            (prev_min, prev_max, _) => {
                // 类型不匹配，保留原值
                min = prev_min;
                max = prev_max;
            }
        }
    }

    ZoneMap {
        min: min.unwrap_or(ColumnValue::Null),
        max: max.unwrap_or(ColumnValue::Null),
        null_count,
        distinct_count: seen.len(),
    }
}

/// 块级 zone_map 裁剪：检查过滤条件是否可能在此块中匹配
fn block_may_match(
    block: &PaxBlock,
    filters: &HashMap<String, Value>,
    field_index: &HashMap<String, usize>,
) -> bool {
    for (field_name, filter_value) in filters {
        if let Some(&col_idx) = field_index.get(field_name) {
            if col_idx < block.columns.len() {
                if let Some(ref zm) = block.columns[col_idx].zone_map {
                    let cv = json_to_column_value(filter_value);
                    if !zm.may_contain(&cv) {
                        return false; // zone_map 确认不匹配，跳过整个块
                    }
                }
            }
        }
    }
    true
}

/// 行级过滤
fn row_matches_filters(row: &Row, filters: &HashMap<String, Value>) -> bool {
    for (field_name, filter_value) in filters {
        if let Some(cv) = row.get(field_name) {
            if !cv.eq_json(filter_value) {
                return false;
            }
        }
    }
    true
}

/// 原子操作（如 increment）
fn apply_atomic_op(current: &ColumnValue, op: &Value) -> ColumnValue {
    match (current, op) {
        (ColumnValue::Int64(cur), Value::Number(n)) => {
            if let Some(delta) = n.as_i64() {
                ColumnValue::Int64(cur + delta)
            } else {
                json_to_column_value(op)
            }
        }
        (ColumnValue::Float64(cur), Value::Number(n)) => {
            if let Some(delta) = n.as_f64() {
                ColumnValue::Float64(cur + delta)
            } else {
                json_to_column_value(op)
            }
        }
        _ => json_to_column_value(op),
    }
}

// ========================================================================
// 测试
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_entity() -> EntityDef {
        EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "age".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "salary".into(),
                    field_type: FieldType::F64,
                    ..Default::default()
                },
                FieldDef {
                    name: "status".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            relations: HashMap::new(),
            mode: Default::default(),
        }
    }

    fn make_user_values(id: i64) -> HashMap<String, Value> {
        let mut m = HashMap::new();
        m.insert("id".into(), serde_json::json!(id));
        m.insert("name".into(), serde_json::json!(format!("user_{id}")));
        m.insert("age".into(), serde_json::json!(25 + id % 50));
        m.insert(
            "salary".into(),
            serde_json::json!(50000.0 + id as f64 * 100.0),
        );
        m.insert("status".into(), serde_json::json!("active"));
        m
    }

    #[test]
    fn test_pax_insert_and_get() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        backend.insert("users", 1, make_user_values(1)).unwrap();
        let row = backend.get("users", 1).unwrap().unwrap();
        assert_eq!(row.key, 1);
        assert_eq!(row.get("name").unwrap().as_str(), Some("user_1"));
    }

    #[test]
    fn test_pax_rotate_and_get() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        // 插入超过 BLOCK_SIZE 行，触发旋转
        for i in 0..2000i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }

        // 从列式块中点查
        let row = backend.get("users", 500).unwrap().unwrap();
        assert_eq!(row.key, 500);
        assert_eq!(row.get("name").unwrap().as_str(), Some("user_500"));

        // 从缓冲区中点查
        let row = backend.get("users", 1999).unwrap().unwrap();
        assert_eq!(row.key, 1999);
    }

    #[test]
    fn test_pax_scan() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        for i in 0..100i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }

        let rows = backend.scan("users").unwrap();
        assert_eq!(rows.len(), 100);
    }

    #[test]
    fn test_pax_scan_projected() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        for i in 0..100i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }

        // 只读 name 和 age 两列
        let rows = backend
            .scan_projected("users", &["name".into(), "age".into()])
            .unwrap();
        assert_eq!(rows.len(), 100);
        // 投影后只有 2 列
        assert_eq!(rows[0].values.len(), 2);
    }

    #[test]
    fn test_pax_update() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        backend.insert("users", 1, make_user_values(1)).unwrap();
        // 刷新到列式块
        for i in 2..2000i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }

        let mut updates = HashMap::new();
        updates.insert("name".into(), serde_json::json!("updated_user"));
        backend.update("users", 1, updates).unwrap();

        let row = backend.get("users", 1).unwrap().unwrap();
        assert_eq!(row.get("name").unwrap().as_str(), Some("updated_user"));
    }

    #[test]
    fn test_pax_delete() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        for i in 0..2000i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }

        backend.delete("users", 500).unwrap();
        assert!(backend.get("users", 500).unwrap().is_none());

        let rows = backend.scan("users").unwrap();
        assert_eq!(rows.len(), 1999);
    }

    #[test]
    fn test_pax_scan_filtered() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        for i in 0..100i64 {
            let mut vals = make_user_values(i);
            if i % 2 == 0 {
                vals.insert("status".into(), serde_json::json!("inactive"));
            }
            backend.insert("users", i, vals).unwrap();
        }

        let mut filters = HashMap::new();
        filters.insert("status".into(), serde_json::json!("inactive"));
        let rows = backend.scan_filtered("users", &filters).unwrap();
        assert_eq!(rows.len(), 50);
    }

    #[test]
    fn test_pax_batch_insert() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        let rows: Vec<(i64, HashMap<String, Value>)> =
            (0..5000i64).map(|i| (i, make_user_values(i))).collect();
        backend.insert_many("users", &rows).unwrap();

        let all = backend.scan("users").unwrap();
        assert_eq!(all.len(), 5000);

        let row = backend.get("users", 2500).unwrap().unwrap();
        assert_eq!(row.get("name").unwrap().as_str(), Some("user_2500"));
    }
}
