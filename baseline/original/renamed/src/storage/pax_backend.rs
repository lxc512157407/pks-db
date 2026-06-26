/// PAX (Partition Attributes Across) 瀛樺偍寮曟搸
///
/// 鍐欐椂鎸夎杩藉姞锛堝揩锛夛紝鏀掓弧 1024 琛屽悗鏃嬭浆鎴愬垪瀛橈紙~20碌s锛夛紝
/// 璇绘椂鎸夊垪鎵弿锛堝揩锛夛紝鏀寔鍒楄鍓?+ 琛岃鍓?+ 寤惰繜鐗╁寲銆?///
/// 鏍稿績鎬濇兂锛?///   - 鍐欏叆: Row 鈫?PaxBuffer (琛岀紦鍐诧紝Vec::push)
///   - 鏃嬭浆: PaxBuffer 鈫?ColumnBlock 脳 N 鍒?(涓€娆℃€ц浆鎹?
///   - 鐐规煡: key 鈫?(block_id, offset) 鈫?姣忓垪璇讳竴涓€?鈫?缁勮 Row
///   - 鍏ㄦ壂: 鍙鐩爣鍒?+ zone_map 璺宠繃涓嶅尮閰嶅潡 鈫?寤惰繜鐗╁寲
use crate::entity::EntityDef;
use crate::error::{PksError, PksResult};
use crate::storage::aeris_filter::AerisFilter;
use crate::storage::bloom::FieldBloomFilters;
use crate::storage::columnar_store::{ColumnBlock, ColumnValue, ZoneMap, BLOCK_SIZE};
use crate::storage::gpu::{ColumnFilterInput, FilterOp, FilterValue, GpuExecutorRouter};
use crate::storage::pks_backend::{CompactValue, Row, SmallStr, StorageBackend, Transaction};
use crate::storage::pax_double_buffer::DirtyBitmap;
use crate::storage::pax_incremental::{BlockDirtyMap, IncrementalCheckpoint, IncrementalStats};
use crate::storage::tiered_store::{TieredStore, TieredConfig, estimate_blocks_size};
use crate::storage::pax_parallel::{adaptive_threshold, parallel_scan_blocks, parallel_scan_filtered_blocks};
use crate::storage::pax_wal::{PaxWalManager, PaxWalOp};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};

// ========================================================================
// PaxBlock 鈥?涓€涓?PAX 鍧楋紙1024 琛岋紝鍒楀紡瀛樺偍锛?// ========================================================================

/// PAX 鍧楋細琛屾棆杞悗鐨勫垪寮忓瓨鍌ㄥ崟鍏?#[derive(Clone)]
struct PaxBlock {
    /// 涓婚敭鏁扮粍 [block 鍐呯殑 key]
    keys: Vec<i64>,
    /// 姣忓垪涓€涓?ColumnBlock锛屾寜 field_index 绱㈠紩
    columns: Vec<ColumnBlock>,
    /// 鍒犻櫎鏍囪锛坱rue = 宸插垹闄わ級
    deleted: Vec<bool>,
    /// 琛屾暟
    row_count: usize,
    /// 鍧楃骇 Bloom Filter 鈥?蹇€熸帓闄や笉鍖呭惈鐩爣鍊肩殑鍧?    bloom: Option<FieldBloomFilters>,
    /// 鏄惁宸茶 TieredStore 娣樻卑锛堟暟鎹湪 Warm 灞傦級
    evicted: bool,
}

impl PaxBlock {
    fn new(num_columns: usize) -> Self {
        PaxBlock {
            keys: Vec::with_capacity(BLOCK_SIZE),
            columns: (0..num_columns).map(|_| ColumnBlock::new()).collect(),
            deleted: vec![false; BLOCK_SIZE],
            row_count: 0,
            bloom: None,
            evicted: false,
        }
    }

    /// 浠庤缂撳啿鍖烘棆杞敓鎴?PaxBlock
    fn rotate_from_rows(rows: &[(i64, HashMap<String, Value>)], field_names: &[String]) -> Self {
        let num_rows = rows.len();
        let num_cols = field_names.len();
        let mut block = PaxBlock::new(num_cols);
        block.row_count = num_rows;

        // 鍒濆鍖栧垪
        block.keys = rows.iter().map(|(k, _)| *k).collect();
        block.deleted = vec![false; num_rows];

        // 鎸夊垪鎷嗗垎
        let mut bloom = FieldBloomFilters::new();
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

                // 鏋勫缓 Bloom Filter锛堝瓧绗︿覆鍒楋級
                if let ColumnValue::String(ref s) = col.data.last().unwrap() {
                    bloom.insert(field_name, s, num_rows as u32);
                }
            }

            // 璁＄畻 zone_map
            col.zone_map = Some(compute_zone_map(&col.data));
        }

        block.bloom = Some(bloom);
        block
    }

    /// 鎵归噺鎵弿锛氬垪鏁版嵁鐩存帴鏃嬭浆鎴愯锛岄浂涓棿鍒嗛厤
    fn scan_rows(&self, field_names: &[String]) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.row_count);
        let num_cols = field_names.len();
        let field_names_arc = Arc::new(field_names.to_vec());

        for offset in 0..self.row_count {
            if self.deleted[offset] {
                continue;
            }
            let mut values = smallvec::SmallVec::with_capacity(num_cols);
            for col_idx in 0..num_cols {
                let cv =
                    if col_idx < self.columns.len() && offset < self.columns[col_idx].data.len() {
                        column_value_to_compact(&self.columns[col_idx].data[offset])
                    } else {
                        CompactValue::Null
                    };
                values.push(cv);
            }
            rows.push(Row {
                key: self.keys[offset],
                field_names: Arc::clone(&field_names_arc),
                values,
            });
        }

        rows
    }

    /// 鎵归噺鎶曞奖鎵弿锛氬彧璇荤洰鏍囧垪锛屽垪鏁版嵁鐩存帴鏃嬭浆鎴愯
    fn scan_rows_projected(&self, col_indices: &[usize], proj_fields: &[String]) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.row_count);
        let num_proj = col_indices.len();
        let field_names_arc = Arc::new(proj_fields.to_vec());

        for offset in 0..self.row_count {
            if self.deleted[offset] {
                continue;
            }
            let mut values = smallvec::SmallVec::with_capacity(num_proj);
            for &col_idx in col_indices {
                let cv =
                    if col_idx < self.columns.len() && offset < self.columns[col_idx].data.len() {
                        column_value_to_compact(&self.columns[col_idx].data[offset])
                    } else {
                        CompactValue::Null
                    };
                values.push(cv);
            }
            rows.push(Row {
                key: self.keys[offset],
                field_names: Arc::clone(&field_names_arc),
                values,
            });
        }

        rows
    }

    /// 鐐规煡锛氫粠鎸囧畾琛岃鍙栨墍鏈夊垪锛岀粍瑁呮垚 Row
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
// PaxTable 鈥?涓€寮犺〃鐨?PAX 瀛樺偍
// ========================================================================

struct PaxTable {
    /// 琛?schema
    field_names: Vec<String>,
    /// field_name 鈫?field_index 鏄犲皠
    field_index: HashMap<String, usize>,
    /// 宸叉棆杞殑鍒楀紡鍧?    blocks: Vec<PaxBlock>,
    /// 鍐欑紦鍐插尯锛堣鏍煎紡锛屾敀婊″悗鏃嬭浆锛?    buffer: Vec<(i64, HashMap<String, Value>)>,
    /// Binary write buffer (CompactValue 鈫?ColumnValue, zero JSON)
    buffer_compact: Vec<(i64, Vec<ColumnValue>)>,
    /// key 鈫?(block_idx, row_offset) 绱㈠紩
    key_index: HashMap<i64, (usize, usize)>,
    /// 鎬昏鏁帮紙鍚凡鍒犻櫎锛?    total_rows: usize,
    /// Aeris Filter 鈥?鑷€傚簲鑼冨洿杩囨护鍣?    aeris: AerisFilter,
    /// 鍒楃骇鑴忔爣璁帮紙澧為噺 checkpoint 渚濇嵁锛?    dirty: DirtyBitmap,
    /// 鍧楃骇鑴忔爣璁帮紙澧為噺 checkpoint 鍙埛鑴忓潡锛?    block_dirty: BlockDirtyMap,
    /// 涓夊眰鍐呭瓨绠＄悊鍣?    tiered: TieredStore,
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
            buffer_compact: Vec::with_capacity(BLOCK_SIZE),
            key_index: HashMap::new(),
            total_rows: 0,
            aeris: AerisFilter::new(),
            dirty: DirtyBitmap::new(entity.fields.len()),
            block_dirty: BlockDirtyMap::new(),
            tiered: TieredStore::with_default(),
        }
    }

    /// 鍐欏叆涓€琛屽埌缂撳啿鍖猴紝婊″垯鏃嬭浆
    fn insert_row(&mut self, key: i64, values: HashMap<String, Value>) {
        self.buffer.push((key, values));
        self.dirty.mark_all_dirty();

        if self.buffer.len() >= BLOCK_SIZE {
            self.flush_buffer();
        }
    }

    /// Binary path: CompactValue 鈫?ColumnValue, zero JSON conversion
    fn insert_compact_row(&mut self, key: i64, values: &[CompactValue]) {
        // CompactValue 鈫?ColumnValue directly
        let cvs: Vec<ColumnValue> = values.iter().map(compact_to_column_value).collect();
        self.buffer_compact.push((key, cvs));
        self.dirty.mark_all_dirty();

        if self.buffer_compact.len() >= BLOCK_SIZE {
            self.flush_buffer_compact();
        }
    }

    /// Flush compact buffer 鈫?column block (zero JSON)
    fn flush_buffer_compact(&mut self) {
        if self.buffer_compact.is_empty() {
            return;
        }

        let block_idx = self.blocks.len();
        let num_rows = self.buffer_compact.len();
        let num_cols = self.field_names.len().max(self.buffer_compact.first().map(|(_, v)| v.len()).unwrap_or(0));
        let mut block = PaxBlock::new(num_cols);
        block.row_count = num_rows;
        block.keys = self.buffer_compact.iter().map(|(k, _)| *k).collect();
        block.deleted = vec![false; num_rows];

        let mut bloom = FieldBloomFilters::new();
        for col_idx in 0..num_cols {
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;

            for (_, cvs) in self.buffer_compact.iter() {
                let cv = cvs.get(col_idx).cloned().unwrap_or(ColumnValue::Null);
                let is_null = cv.is_null();
                col.data.push(cv);
                col.null_bitmap.push(is_null);

                if let ColumnValue::String(ref s) = col.data.last().unwrap() {
                    let field_name = self.field_names.get(col_idx).map(|s| s.as_str()).unwrap_or("");
                    bloom.insert(field_name, s, num_rows as u32);
                }
            }

            col.zone_map = Some(compute_zone_map(&col.data));
        }

        block.bloom = Some(bloom);

        for (offset, &key) in block.keys.iter().enumerate() {
            self.key_index.insert(key, (block_idx, offset));
        }

        if let (Some(&min_key), Some(&max_key)) = (block.keys.first(), block.keys.last()) {
            self.aeris.add_block(min_key.min(max_key), min_key.max(max_key));
        }

        self.total_rows += block.row_count;
        self.blocks.push(block);
        self.block_dirty.mark_block_dirty(block_idx);
        self.tiered.register_hot(block_idx, self.estimate_block_size(block_idx));
        self.maybe_rebalance();
        self.buffer_compact.clear();
    }

    /// Rotate buffer 鈫?column block (legacy JSON path)
    fn flush_buffer(&mut self) {
        if self.buffer.is_empty() {
            return;
        }

        let block_idx = self.blocks.len();
        let block = PaxBlock::rotate_from_rows(&self.buffer, &self.field_names);

        // 寤虹珛 key 绱㈠紩
        for (offset, &key) in block.keys.iter().enumerate() {
            self.key_index.insert(key, (block_idx, offset));
        }

        // 鏇存柊 Aeris Filter
        if let (Some(&min_key), Some(&max_key)) = (block.keys.first(), block.keys.last()) {
            self.aeris
                .add_block(min_key.min(max_key), min_key.max(max_key));
        }

        self.total_rows += block.row_count;
        self.blocks.push(block);
        self.block_dirty.mark_block_dirty(block_idx);
        self.tiered.register_hot(block_idx, self.estimate_block_size(block_idx));
        self.maybe_rebalance();
        self.buffer.clear();
    }

    /// 鐐规煡
    fn get(&self, key: i64) -> Option<Row> {
        // 鍏堟煡缂撳啿鍖猴紙鏈棆杞殑琛岋級
        for (k, values) in self.buffer.iter().rev() {
            if *k == key {
                let row = values_to_row(key, values, &self.field_names);
                return Some(row);
            }
        }

        // 鍐嶆煡鍒楀紡鍧?        if let Some(&(block_idx, offset)) = self.key_index.get(&key) {
            if let Some(block) = self.blocks.get(block_idx) {
                return block.get_row(offset, &self.field_names);
            }
        }

        None
    }

    /// 鏇存柊涓€琛?    fn update_row(&mut self, key: i64, updates: &HashMap<String, Value>) -> bool {
        // 鍏堝埛鏂扮紦鍐插尯纭繚鏁版嵁鍦ㄥ垪寮忓潡涓?        self.flush_buffer();

        if let Some(&(block_idx, offset)) = self.key_index.get(&key) {
            if let Some(block) = self.blocks.get_mut(block_idx) {
                if offset < block.row_count && !block.deleted[offset] {
                    // 鏇存柊姣忎釜鍒楃殑鍊?                    for (field_name, new_value) in updates {
                        if let Some(&col_idx) = self.field_index.get(field_name) {
                            if col_idx < block.columns.len() {
                                let col = &mut block.columns[col_idx];
                                let cv = json_to_column_value(new_value);
                                if offset < col.data.len() {
                                    col.data[offset] = cv;
                                    col.null_bitmap[offset] = col.data[offset].is_null();
                                    // 閲嶆柊璁＄畻 zone_map
                                    col.zone_map = Some(compute_zone_map(&col.data));
                                    // 鏍囪姝ゅ垪涓鸿剰
                                    self.dirty.mark_dirty(col_idx);
                                }
                            }
                        }
                    }
                    // 鏍囪姝ゅ潡涓鸿剰
                    self.block_dirty.mark_block_dirty(block_idx);
                    return true;
                }
            }
        }
        false
    }

    /// 鍒犻櫎涓€琛?    fn delete_row(&mut self, key: i64) -> bool {
        // 鍏堝埛鏂扮紦鍐插尯
        self.flush_buffer();

        if let Some(&(block_idx, offset)) = self.key_index.get(&key) {
            if let Some(block) = self.blocks.get_mut(block_idx) {
                if offset < block.row_count && !block.deleted[offset] {
                    block.deleted[offset] = true;
                    self.key_index.remove(&key);
                    self.block_dirty.mark_block_dirty(block_idx);
                    return true;
                }
            }
        }
        false
    }

    /// 鍏ㄦ壂鎻?鈥?鑷€傚簲骞惰锛堝潡澶氳蛋 rayon 澶氭牳锛屽潡灏戣蛋鍗曠嚎绋嬶級
    fn scan_all(&self) -> Vec<Row> {
        let threshold = adaptive_threshold();

        // 骞惰鎵弿鍧楋紙鑷€傚簲闄嶇骇锛?        let mut rows = if self.blocks.len() >= threshold {
            parallel_scan_blocks(self.blocks.len(), |i| {
                self.blocks[i].scan_rows(&self.field_names)
            })
        } else {
            let mut r = Vec::with_capacity(self.total_rows);
            for block in &self.blocks {
                r.extend(block.scan_rows(&self.field_names));
            }
            r
        };

        // 鎵弿缂撳啿鍖猴紙琛屾牸寮忥紝閫氬父寰堝皬锛?        for (key, values) in &self.buffer {
            rows.push(values_to_row(*key, values, &self.field_names));
        }

        rows
    }

    /// 鎶曞奖鎵弿 鈥?鍙闇€瑕佺殑鍒楋紝鎸夊垪椤哄簭璇诲彇鍚庢棆杞紙鍒楄鍓?+ cache 鍙嬪ソ锛?    fn scan_projected(&self, fields: &[String]) -> Vec<Row> {
        if fields.is_empty() {
            return self.scan_all();
        }

        // 鎵惧嚭闇€瑕佽鍙栫殑鍒楃储寮?        let col_indices: Vec<usize> = fields
            .iter()
            .filter_map(|f| self.field_index.get(f).copied())
            .collect();

        let mut rows = Vec::with_capacity(self.total_rows);

        // 鍒楀紡鍧楋細鎵归噺鎸夊垪璇诲彇 + 鏃嬭浆
        for block in &self.blocks {
            rows.extend(block.scan_rows_projected(&col_indices, fields));
        }

        // 缂撳啿鍖猴細鎶曞奖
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

    /// 杩囨护鎵弿 鈥?鍒楃骇杩囨护 鈫?鍒楃洿鎺ユ棆杞垚琛岋紙闆朵腑闂村垎閰嶏級
    ///
    /// PAX 鏁版嵁娴侊細鍒楀紡杩囨护 鈫?鍖归厤鐨勫垪鏁版嵁鐩存帴鏃嬭浆鎴愯 鈫?杩斿洖
    /// 涓嶅仛閫愯缁勮锛屼笉鍋氫腑闂?Vec锛屽垪澶勭悊瀹岀洿鎺ユ棆杞?    fn scan_filtered(&self, filters: &HashMap<String, Value>) -> Vec<Row> {
        let mut rows = Vec::new();

        // Aeris Filter锛氭彁鍙?key 鑼冨洿鏉′欢锛岄杩囨护鍧?        let (key_low, key_high) = extract_key_range(filters);
        let candidate_blocks: Vec<usize> = if let (Some(low), Some(high)) = (key_low, key_high) {
            self.aeris.query_range(low, high)
        } else if let Some(low) = key_low {
            self.aeris.query_range(low, i64::MAX)
        } else if let Some(high) = key_high {
            self.aeris.query_range(i64::MIN, high)
        } else {
            (0..self.blocks.len()).collect()
        };

        // 棰勮绠楄繃婊ゅ垪绱㈠紩
        let filter_cols: Vec<(usize, ColumnValue)> = filters
            .iter()
            .filter_map(|(name, val)| {
                self.field_index
                    .get(name)
                    .map(|&idx| (idx, json_to_column_value(val)))
            })
            .collect();

        let field_names_arc = Arc::new(self.field_names.clone());
        let num_fields = self.field_names.len();

        // 鑷€傚簲骞惰杩囨护鎵弿锛氬€欓€夊潡澶氭椂璧?rayon
        let scan_one_block = |block_idx: usize| -> Vec<Row> {
            let block = &self.blocks[block_idx];
            let mut block_rows = Vec::new();

            // zone_map 瑁佸壀锛氳烦杩囨暣涓潡
            if !block_may_match(block, filters, &self.field_index) {
                return block_rows;
            }

            // Bloom Filter 瑁佸壀锛氬瓧绗︿覆瀛楁蹇€熸帓闄?            if let Some(ref bloom) = block.bloom {
                let bloom_reject = filters.iter().any(|(name, val)| {
                    if let Value::String(s) = val {
                        bloom.has_field(name) && !bloom.might_contain(name, s)
                    } else {
                        false
                    }
                });
                if bloom_reject {
                    return block_rows;
                }
            }

            // 鈹€鈹€ SIMD 鍚戦噺鍖栬繃婊よ矾寰?鈹€鈹€
            if filter_cols.len() == 1 {
                let (col_idx, ref filter_cv) = filter_cols[0];
                if let ColumnValue::Int64(target) = filter_cv {
                    if col_idx < block.columns.len() {
                        let matched_offsets =
                            simd_filter_i64_eq(&block.columns[col_idx].data, *target);

                        for offset in matched_offsets {
                            if offset >= block.row_count || block.deleted[offset] {
                                continue;
                            }
                            let mut values = smallvec::SmallVec::with_capacity(num_fields);
                            for ci in 0..num_fields {
                                let cv = if ci < block.columns.len()
                                    && offset < block.columns[ci].data.len()
                                {
                                    column_value_to_compact(&block.columns[ci].data[offset])
                                } else {
                                    CompactValue::Null
                                };
                                values.push(cv);
                            }
                            block_rows.push(Row {
                                key: block.keys[offset],
                                field_names: Arc::clone(&field_names_arc),
                                values,
                            });
                        }
                        return block_rows;
                    }
                }
            }

            // 鈹€鈹€ 鏍囬噺鍥為€€璺緞 鈹€鈹€
            for offset in 0..block.row_count {
                if block.deleted[offset] {
                    continue;
                }

                let matched = filter_cols.iter().all(|(col_idx, filter_cv)| {
                    if *col_idx < block.columns.len() && offset < block.columns[*col_idx].data.len()
                    {
                        block.columns[*col_idx].data[offset] == *filter_cv
                    } else {
                        false
                    }
                });

                if matched {
                    let mut values = smallvec::SmallVec::with_capacity(num_fields);
                    for col_idx in 0..num_fields {
                        let cv = if col_idx < block.columns.len()
                            && offset < block.columns[col_idx].data.len()
                        {
                            column_value_to_compact(&block.columns[col_idx].data[offset])
                        } else {
                            CompactValue::Null
                        };
                        values.push(cv);
                    }
                    block_rows.push(Row {
                        key: block.keys[offset],
                        field_names: Arc::clone(&field_names_arc),
                        values,
                    });
                }
            }
            block_rows
        };

        let threshold = adaptive_threshold();
        if candidate_blocks.len() >= threshold {
            rows.extend(parallel_scan_filtered_blocks(&candidate_blocks, |i| scan_one_block(i)));
        } else {
            for &block_idx in &candidate_blocks {
                rows.extend(scan_one_block(block_idx));
            }
        }

        // 缂撳啿鍖轰篃妫€鏌?        for (key, vals) in &self.buffer {
            let row = values_to_row(*key, vals, &self.field_names);
            if row_matches_filters(&row, filters) {
                rows.push(row);
            }
        }

        rows
    }

    // ================================================================
    // TieredStore 闆嗘垚鏂规硶
    // ================================================================

    /// 浼扮畻鍗曚釜鍧楃殑鍐呭瓨澶у皬
    fn estimate_block_size(&self, block_idx: usize) -> usize {
        if let Some(block) = self.blocks.get(block_idx) {
            let col_size: usize = block.columns.iter().map(|c| {
                c.data.len() * 12 + c.null_bitmap.len() + 64
            }).sum();
            col_size + block.keys.len() * 8 + block.deleted.len()
        } else {
            0
        }
    }

    /// 纭繚鍧楀湪 Hot 灞傦紙濡傛灉琚窐姹板埌 Warm锛岃嚜鍔ㄨВ鍘嬫檵鍗囧洖鏉ワ級
    fn ensure_block_hot(&mut self, block_idx: usize) {
        if self.blocks.get(block_idx).map_or(false, |b| !b.evicted) {
            // 宸插湪 Hot锛宼ouch LRU
            self.tiered.touch_hot(block_idx);
            return;
        }

        // 灏濊瘯浠?Warm 灞傛檵鍗?        if let Some((columns, keys, deleted, row_count)) = self.tiered.promote_block(block_idx) {
            if let Some(block) = self.blocks.get_mut(block_idx) {
                block.columns = columns;
                block.keys = keys;
                block.deleted = deleted;
                block.row_count = row_count;
                block.evicted = false;
            }
        }
    }

    /// 鑷姩鏁寸悊锛欻ot 瓒呴绠?鈫?闄嶇骇鍒?Warm
    fn maybe_rebalance(&mut self) {
        let to_demote = self.tiered.needs_demotion();
        for block_idx in to_demote {
            if let Some(block) = self.blocks.get(block_idx) {
                if block.evicted {
                    continue;
                }
                let keys = block.keys.clone();
                let deleted = block.deleted.clone();
                let row_count = block.row_count;
                let columns = block.columns.clone();

                self.tiered.demote_block(
                    block_idx,
                    keys,
                    deleted,
                    row_count,
                    &columns,
                );

                // 娓呯┖鍧楁暟鎹紝鏍囪涓哄凡娣樻卑
                if let Some(block) = self.blocks.get_mut(block_idx) {
                    block.columns.clear();
                    block.evicted = true;
                }
            }
        }

        // Warm 瓒呴绠?鈫?娣樻卑
        let _evicted = self.tiered.evict_over_budget();
        // evicted 鍧楁暟鎹凡鍦?.pax 鏂囦欢涓紝鐩存帴涓㈠純
    }

    /// 鑾峰彇鍒嗗眰瀛樺偍缁熻
    fn tiered_stats(&self) -> crate::storage::tiered_store::TieredStats {
        self.tiered.stats()
    }
}

// ========================================================================
// PaxBackend 鈥?PAX 瀛樺偍寮曟搸
// ========================================================================

/// PAX 瀛樺偍寮曟搸
pub struct PaxBackend {
    tables: RwLock<HashMap<String, PaxTable>>,
    gpu_router: GpuExecutorRouter,
    /// WAL 绠＄悊鍣紙鎸佷箙鍖?+ 鐭ヨ瘑娴侊級
    wal: PaxWalManager,
    /// 澧為噺妫€鏌ョ偣绠＄悊鍣?    incremental: IncrementalCheckpoint,
    /// 澧為噺缁熻
    incremental_stats: parking_lot::Mutex<IncrementalStats>,
}

impl PaxBackend {
    /// 鍒涘缓绾唴瀛樺紩鎿庯紙鏃?WAL锛屼笉鎸佷箙鍖栵級
    pub fn new() -> Self {
        PaxBackend {
            tables: RwLock::new(HashMap::new()),
            gpu_router: GpuExecutorRouter::new(),
            wal: PaxWalManager::new_in_memory(),
            incremental: IncrementalCheckpoint::new(),
            incremental_stats: parking_lot::Mutex::new(IncrementalStats::default()),
        }
    }

    /// 鍒涘缓甯?WAL 鎸佷箙鍖栫殑寮曟搸
    pub fn new_with_wal(data_dir: impl AsRef<Path>) -> std::io::Result<Self> {
        let wal = PaxWalManager::new_with_wal(&data_dir)?;
        Ok(PaxBackend {
            tables: RwLock::new(HashMap::new()),
            gpu_router: GpuExecutorRouter::new(),
            wal,
            incremental: IncrementalCheckpoint::new(),
            incremental_stats: parking_lot::Mutex::new(IncrementalStats::default()),
        })
    }

    /// GPU 鍔犻€熸壂鎻忚繃婊わ紙澶ф暟鎹噺鑷姩鍚敤锛?    fn gpu_scan_filtered(
        &self,
        table: &PaxTable,
        filters: &HashMap<String, Value>,
    ) -> Option<Vec<Row>> {
        // 璁＄畻鎬昏鏁?        let total_rows: usize = table.blocks.iter().map(|b| b.row_count).sum();
        if total_rows < 5000 {
            return None; // 灏忔暟鎹噺璧?CPU
        }

        // 鏋勫缓 ColumnFilterInput
        let mut column_inputs = Vec::new();
        for (name, val) in filters {
            if let Some(&col_idx) = table.field_index.get(name) {
                if col_idx < table.blocks[0].columns.len() {
                    // 浠庢墍鏈夊潡鏀堕泦鍒楁暟鎹?                    let mut values = Vec::with_capacity(total_rows);
                    for block in &table.blocks {
                        if col_idx < block.columns.len() {
                            for cv in &block.columns[col_idx].data {
                                values.push(column_value_to_f64(cv));
                            }
                        }
                    }

                    // 瑙ｆ瀽杩囨护鏉′欢
                    if let Some(op) = parse_filter_op(val) {
                        column_inputs.push(ColumnFilterInput {
                            column: name.clone(),
                            values,
                            op,
                        });
                    }
                }
            }
        }

        if column_inputs.is_empty() {
            return None;
        }

        // GPU 鎵弿杩囨护
        let result = self
            .gpu_router
            .scan_filter_with_threshold(&column_inputs, total_rows);

        // 灏嗚鍙疯浆鎹负 Row
        let mut rows = Vec::with_capacity(result.count);
        let field_names = &table.field_names;
        let num_fields = field_names.len();

        for &row_idx in &result.row_indices {
            let row_idx = row_idx as usize;
            // 鎵惧埌瀵瑰簲鐨勫潡鍜?offset
            let mut remaining = row_idx;
            let mut block_idx = 0;
            let mut offset = 0;

            for (i, block) in table.blocks.iter().enumerate() {
                if remaining < block.row_count {
                    block_idx = i;
                    offset = remaining;
                    break;
                }
                remaining -= block.row_count;
                block_idx = i + 1;
            }

            if block_idx >= table.blocks.len() {
                continue;
            }

            let block = &table.blocks[block_idx];
            if offset >= block.row_count || block.deleted[offset] {
                continue;
            }

            // 鏃嬭浆鎴愯
            let mut values = smallvec::SmallVec::with_capacity(num_fields);
            for ci in 0..num_fields {
                let cv = if ci < block.columns.len() && offset < block.columns[ci].data.len() {
                    column_value_to_compact(&block.columns[ci].data[offset])
                } else {
                    CompactValue::Null
                };
                values.push(cv);
            }

            rows.push(Row {
                key: block.keys[offset],
                field_names: Arc::new(field_names.clone()),
                values,
            });
        }

        Some(rows)
    }
}

impl StorageBackend for PaxBackend {
    fn open(&self, path: &Path) -> PksResult<()> {
        // Phase 1: 鍔犺浇鎵€鏈?.pax 鏂囦欢锛堝熀纭€蹇収锛?        if path.exists() {
            let mut tables = self.tables.write().unwrap();
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("pax") {
                        if let Some(table_name) = p.file_stem().and_then(|s| s.to_str()) {
                            if let Some(entity) = crate::entity::get_entity(table_name) {
                                if let Ok(table) = PaxTable::load_from_file(&p, &entity) {
                                    tables.insert(table_name.to_string(), table);
                                }
                            }
                        }
                    }
                }
            }
        }

        // Phase 2: WAL 澧為噺閲嶆斁锛堟仮澶?.pax 蹇収涔嬪悗鐨勬暟鎹彉鏇达級
        let _tables_clone = self.tables.read().unwrap().keys().cloned().collect::<Vec<_>>();
        let _ = self.wal.wal_replay(|table, key, op| {
            let mut tables = self.tables.write().unwrap();
            if let Some(t) = tables.get_mut(table) {
                match op {
                    PaxWalOp::Insert(values) => {
                        t.insert_row(key, values.clone());
                    }
                    PaxWalOp::Update(updates) => {
                        t.update_row(key, updates);
                    }
                    PaxWalOp::Delete => {
                        t.delete_row(key);
                    }
                }
            }
        });

        Ok(())
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        tables.insert(entity.table_name.clone(), PaxTable::new(entity));
        Ok(())
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        // 鍐欏墠 WAL
        let _ = self.wal.wal_append(table, key, PaxWalOp::Insert(values.clone()));
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;
        t.insert_row(key, values);
        Ok(())
    }

    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;
        for (key, values) in rows {
            t.insert_row(*key, values.clone());
        }
        Ok(())
    }

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;
        
        // Zero JSON path: CompactValue 鈫?ColumnValue directly
        t.insert_compact_row(key, values);
        Ok(())
    }

    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;
        
        if let Some(row) = t.get(key) {
            // 灏?CompactValue 搴忓垪鍖栦负浜岃繘鍒?            let mut buf = Vec::with_capacity(row.values.len() * 16);
            for val in row.values.iter() {
                crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
            }
            Ok(Some(Arc::new(buf)))
        } else {
            Ok(None)
        }
    }

    /// 浼樺寲鐨?get 瀹炵幇锛氱洿鎺ヨ鍙栵紝涓嶈蛋榛樿鐨?get_raw 璺緞
    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;
        Ok(t.get(key).map(Arc::new))
    }

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        let _ = self.wal.wal_append(table, key, PaxWalOp::Update(HashMap::new()));
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;
        
        // 鑾峰彇瀛楁鍚嶅垪琛?        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        
        // 鏋勫缓鏇存柊 HashMap
        let mut values = HashMap::new();
        for (i, val) in updates.iter().enumerate() {
            if i < field_names.len() {
                values.insert(field_names[i].clone(), val.to_json_value());
            }
        }
        
        t.update_row(key, &values);
        Ok(())
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        // 鍐欏墠 WAL
        let _ = self.wal.wal_append(table, key, PaxWalOp::Update(values.clone()));
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;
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
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;

        // 鍏堝埛鏂扮紦鍐插尯
        t.flush_buffer();

        // 璇诲彇褰撳墠鍊?        if let Some(&(block_idx, offset)) = t.key_index.get(&key) {
            if let Some(block) = t.blocks.get_mut(block_idx) {
                if offset < block.row_count && !block.deleted[offset] {
                    // 搴旂敤鍘熷瓙鎿嶄綔锛堝 increment锛?                    for (field_name, op_value) in atomic_data {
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

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        // 鍐欏墠 WAL
        let _ = self.wal.wal_append(table, key, PaxWalOp::Delete);
        let mut tables = self.tables.write().unwrap();
        let t = tables
            .get_mut(table)
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;
        t.delete_row(key);
        Ok(())
    }

    /// 浼樺寲鐨?scan 瀹炵幇锛氱洿鎺ユ壂鎻忥紝涓嶈蛋榛樿鐨?scan_raw 璺緞
    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        // 鍏堝皾璇曟彁鍗?Warm 鍧?        self.promote_warm_blocks(table);
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;
        Ok(t.scan_all())
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;
        Ok(t.scan_projected(fields))
    }

    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;

        // 灏濊瘯 GPU 鍔犻€熸壂鎻忚繃婊わ紙澶ф暟鎹噺鑷姩鍚敤锛?        if let Some(gpu_rows) = self.gpu_scan_filtered(t, filters) {
            return Ok(gpu_rows);
        }

        // CPU 鍥為€€
        Ok(t.scan_filtered(filters))
    }

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        // PAX 鐨?scan_raw锛氬皢琛屽簭鍒楀寲涓轰簩杩涘埗瀛楄妭锛堥浂 JSON 杞崲锛?        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;
        let rows = t.scan_all();
        Ok(rows
            .into_iter()
            .map(|row| {
                let key = row.key;
                let mut buf = Vec::with_capacity(row.values.len() * 16);
                for val in row.values.iter() {
                    crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
                }
                (key, buf)
            })
            .collect())
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let tables = self.tables.read().unwrap();
        let t = tables
            .get(table)
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;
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
            .ok_or_else(|| PksError::StorageError(format!("琛?{} 涓嶅瓨鍦?, table)))?;
        // 鍒锋柊缂撳啿鍖轰互鑾峰緱鍑嗙‘璁℃暟
        // 娉ㄦ剰锛氳繖閲岄渶瑕佸彲鍙樺€熺敤锛屼絾 count 鏄笉鍙彉鐨?        // 杩斿洖宸叉棆杞殑琛屾暟 + 缂撳啿鍖鸿鏁?        let rotated: usize = t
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
// 杈呭姪鍑芥暟
// ========================================================================

/// CompactValue 鈫?ColumnValue (zero JSON, binary path)
fn compact_to_column_value(cv: &CompactValue) -> ColumnValue {
    match cv {
        CompactValue::Null => ColumnValue::Null,
        CompactValue::Bool(b) => ColumnValue::Bool(*b),
        CompactValue::I64(i) => ColumnValue::Int64(*i),
        CompactValue::U64(u) => ColumnValue::Int64(*u as i64),
        CompactValue::F64(f) => ColumnValue::Float64(*f),
        CompactValue::SmallStr(s) => ColumnValue::String(s.as_str().to_string()),
        CompactValue::String(s) => ColumnValue::String(s.clone()),
        CompactValue::Json(v) => json_to_column_value(v),
    }
}

/// serde_json::Value 鈫?ColumnValue (interface layer only)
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

/// ColumnValue 鈫?CompactValue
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

/// ColumnValue 鈫?serde_json::Value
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

/// HashMap<String, Value> 鈫?Row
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

/// 璁＄畻鍒楃殑 zone_map
pub(crate) fn compute_zone_map(data: &[ColumnValue]) -> ZoneMap {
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

        // 鐢?take 閬垮厤鍊熺敤鍐茬獊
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
                // 绫诲瀷涓嶅尮閰嶏紝淇濈暀鍘熷€?                min = prev_min;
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

/// 鍧楃骇 zone_map 瑁佸壀锛氭鏌ヨ繃婊ゆ潯浠舵槸鍚﹀彲鑳藉湪姝ゅ潡涓尮閰?fn block_may_match(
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
                        return false; // zone_map 纭涓嶅尮閰嶏紝璺宠繃鏁翠釜鍧?                    }
                }
            }
        }
    }
    true
}

// 鈹€鈹€ SIMD 鍚戦噺鍖栬繃婊?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
//
// 瀵?Int64 鍒椾娇鐢?SSE2 骞惰姣旇緝锛屾瘡娆″鐞?2 涓?i64銆?// 鏉′欢缂栬瘧锛歺86_64 鐢?SIMD锛屽叾浠栧钩鍙扮敤鏍囬噺鍥為€€銆?
/// SIMD 鍚戦噺鍖?Int64 绛夊€艰繃婊?鈥?涓€娆℃瘮杈?2 涓?i64锛岃繑鍥炲尮閰?offset
#[cfg(target_arch = "x86_64")]
fn simd_filter_i64_eq(column: &[ColumnValue], target: i64) -> Vec<usize> {
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;

    let mut matches = Vec::new();
    let len = column.len();
    let target_vec = unsafe { _mm_set1_epi64x(target) };
    let mut i = 0;

    unsafe {
        while i + 2 <= len {
            let mut buf = [0i64; 2];
            for j in 0..2 {
                buf[j] = match column[i + j] {
                    ColumnValue::Int64(v) => v,
                    _ => i64::MIN,
                };
            }
            let vals = _mm_loadu_si128(buf.as_ptr() as *const _);
            let cmp = _mm_cmpeq_epi64(vals, target_vec);
            let mask = _mm_movemask_epi8(cmp) as u32;
            if mask & 0xFF != 0 {
                matches.push(i);
            }
            if mask & 0xFF00 != 0 {
                matches.push(i + 1);
            }
            i += 2;
        }
    }

    // 鏍囬噺灏鹃儴
    while i < len {
        if let ColumnValue::Int64(v) = column[i] {
            if v == target {
                matches.push(i);
            }
        }
        i += 1;
    }
    matches
}

/// 鏍囬噺鍥為€€锛堥潪 x86_64 骞冲彴锛?#[cfg(not(target_arch = "x86_64"))]
fn simd_filter_i64_eq(column: &[ColumnValue], target: i64) -> Vec<usize> {
    column
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            if *v == ColumnValue::Int64(target) {
                Some(i)
            } else {
                None
            }
        })
        .collect()
}

/// 浠?filters 涓彁鍙?key 鑼冨洿鏉′欢 ($gt, $gte, $lt, $lte)
fn extract_key_range(filters: &HashMap<String, Value>) -> (Option<i64>, Option<i64>) {
    let mut low: Option<i64> = None;
    let mut high: Option<i64> = None;

    for (name, val) in filters {
        if name == "_id" || name == "id" || name == "key" {
            match val {
                Value::Number(n) => {
                    if let Some(v) = n.as_i64() {
                        low = Some(v);
                        high = Some(v);
                    }
                }
                Value::Object(obj) => {
                    for (op, v) in obj {
                        if let Some(n) = v.as_i64() {
                            match op.as_str() {
                                "$gt" => low = Some(low.map_or(n + 1, |l| l.max(n + 1))),
                                "$gte" => low = Some(low.map_or(n, |l| l.max(n))),
                                "$lt" => high = Some(high.map_or(n - 1, |h| h.min(n - 1))),
                                "$lte" => high = Some(high.map_or(n, |h| h.min(n))),
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    (low, high)
}

/// ColumnValue 鈫?f64锛堢敤浜?GPU 鎵弿杩囨护锛?fn column_value_to_f64(cv: &ColumnValue) -> f64 {
    match cv {
        ColumnValue::Null => 0.0,
        ColumnValue::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        ColumnValue::Int64(i) => *i as f64,
        ColumnValue::Float64(f) => *f,
        ColumnValue::String(s) => {
            // 瀛楃涓茬紪鐮佷负 hash 鍊?            let mut hash: u64 = 0;
            for byte in s.bytes() {
                hash = hash.wrapping_mul(31).wrapping_add(byte as u64);
            }
            hash as f64
        }
    }
}

/// 瑙ｆ瀽 JSON 杩囨护鏉′欢涓?FilterOp
fn parse_filter_op(val: &Value) -> Option<FilterOp> {
    match val {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(FilterOp::Eq(FilterValue::Int(i)))
            } else if let Some(f) = n.as_f64() {
                Some(FilterOp::Eq(FilterValue::Float(f)))
            } else {
                None
            }
        }
        Value::String(s) => Some(FilterOp::Eq(FilterValue::Str(s.clone()))),
        Value::Object(obj) => {
            // 瑙ｆ瀽 $gt, $gte, $lt, $lte, $ne, $in, $range
            if let Some(v) = obj.get("$gt") {
                number_to_filter_value(v).map(FilterOp::Gt)
            } else if let Some(v) = obj.get("$gte") {
                number_to_filter_value(v).map(FilterOp::Ge)
            } else if let Some(v) = obj.get("$lt") {
                number_to_filter_value(v).map(FilterOp::Lt)
            } else if let Some(v) = obj.get("$lte") {
                number_to_filter_value(v).map(FilterOp::Le)
            } else if let Some(v) = obj.get("$ne") {
                number_to_filter_value(v).map(FilterOp::Ne)
            } else if let Some(Value::Array(arr)) = obj.get("$in") {
                let values: Vec<FilterValue> =
                    arr.iter().filter_map(number_to_filter_value).collect();
                if values.is_empty() {
                    None
                } else {
                    Some(FilterOp::In(values))
                }
            } else {
                None
            }
        }
        _ => None,
    }
}

fn number_to_filter_value(v: &Value) -> Option<FilterValue> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(FilterValue::Int(i))
            } else if let Some(f) = n.as_f64() {
                Some(FilterValue::Float(f))
            } else {
                None
            }
        }
        Value::String(s) => Some(FilterValue::Str(s.clone())),
        _ => None,
    }
}

/// 琛岀骇杩囨护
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

/// 鍘熷瓙鎿嶄綔锛堝 increment锛?fn apply_atomic_op(current: &ColumnValue, op: &Value) -> ColumnValue {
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
// PAX 鎸佷箙鍖?鈥?鐩存帴浜岃繘鍒?+ mmap 闆舵嫹璐濊鍙?// ========================================================================

use memmap2::Mmap;
use std::fs::File;
use std::io::{self, BufWriter, Read as IoRead, Write as IoWrite};
use std::mem;

const PAX_MAGIC: &[u8; 4] = b"PAX1";
const PAX_VERSION: u32 = 1;

/// PAX 鏂囦欢澶?(32 bytes)
#[derive(Copy, Clone)]
#[repr(C, packed)]
struct PaxFileHeader {
    magic: [u8; 4],
    version: u32,
    num_blocks: u32,
    num_columns: u32,
    block_size: u32,
    reserved: [u8; 12],
}

/// ColumnValue 鏍囩
const CV_NULL: u8 = 0;
const CV_INT64: u8 = 1;
const CV_FLOAT64: u8 = 2;
const CV_STRING: u8 = 3;
const CV_BOOL: u8 = 4;

impl PaxTable {
    /// 灏嗘暣涓〃 flush 鍒?.pax 鏂囦欢
    fn flush_to_file(&mut self, path: &Path, field_names: &[String]) -> io::Result<()> {
        if !self.buffer.is_empty() {
            self.flush_buffer();
        }
        if !self.buffer_compact.is_empty() {
            self.flush_buffer_compact();
        }

        // 纭繚鎵€鏈?evicted 鍧楅兘鎭㈠锛堟暟鎹畬鏁存墠鑳藉啓鍏ワ級
        for block_idx in 0..self.blocks.len() {
            if self.blocks.get(block_idx).map_or(false, |b| b.evicted) {
                self.ensure_block_hot(block_idx);
            }
        }

        let file = File::create(path)?;
        let mut w = BufWriter::new(file);

        let header = PaxFileHeader {
            magic: *PAX_MAGIC,
            version: PAX_VERSION,
            num_blocks: self.blocks.len() as u32,
            num_columns: field_names.len() as u32,
            block_size: BLOCK_SIZE as u32,
            reserved: [0u8; 12],
        };
        let header_bytes = unsafe {
            std::slice::from_raw_parts(
                &header as *const _ as *const u8,
                mem::size_of::<PaxFileHeader>(),
            )
        };
        w.write_all(header_bytes)?;

        for name in field_names {
            let nb = name.as_bytes();
            w.write_all(&(nb.len() as u32).to_le_bytes())?;
            w.write_all(nb)?;
        }

        for block in &self.blocks {
            write_pax_block(&mut w, block)?;
        }

        w.flush()?;
        Ok(())
    }

    /// 浠?.pax 鏂囦欢鍔犺浇琛?    #[allow(dead_code)]
    fn load_from_file(path: &Path, entity: &EntityDef) -> io::Result<Self> {
        let file = File::open(path)?;
        let mmap = unsafe { Mmap::map(&file)? };
        let data = &mmap[..];
        let mut pos = 0;

        // 璇?header锛堢洿鎺ヤ粠 mmap 鍒囩墖璇伙紝闆舵嫹璐濓級
        let hdr_size = mem::size_of::<PaxFileHeader>();
        if data.len() < hdr_size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "PAX file too small",
            ));
        }
        let header = unsafe { *(data.as_ptr() as *const PaxFileHeader) };
        pos += hdr_size;

        if &header.magic != PAX_MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid PAX magic",
            ));
        }
        if header.version != PAX_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unsupported PAX version",
            ));
        }

        let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
        let field_index: HashMap<String, usize> = field_names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), i))
            .collect();

        let mut table = PaxTable {
            field_names,
            field_index,
            blocks: Vec::with_capacity(header.num_blocks as usize),
            buffer: Vec::with_capacity(BLOCK_SIZE),
            buffer_compact: Vec::with_capacity(BLOCK_SIZE),
            key_index: HashMap::new(),
            total_rows: 0,
            aeris: AerisFilter::new(),
            dirty: DirtyBitmap::new(header.num_columns as usize),
            block_dirty: BlockDirtyMap::new(),
            tiered: TieredStore::with_default(),
        };

        // 浠?mmap 鍒囩墖鐩存帴瑙ｆ瀽姣忎釜 block锛堥浂鎷疯礉璇诲彇锛?        for _ in 0..header.num_blocks {
            let (block, new_pos) =
                read_pax_block_from_slice(&data[pos..], header.num_columns as usize)?;
            pos += new_pos;
            let block_idx = table.blocks.len();

            for (offset, &key) in block.keys.iter().enumerate() {
                table.key_index.insert(key, (block_idx, offset));
            }

            if let (Some(&min_key), Some(&max_key)) = (block.keys.first(), block.keys.last()) {
                table
                    .aeris
                    .add_block(min_key.min(max_key), min_key.max(max_key));
            }

            table.total_rows += block.row_count;
            table.blocks.push(block);
        }

        Ok(table)
    }
}

/// 鍐欎竴涓?PaxBlock 鍒版枃浠?fn write_pax_block(w: &mut BufWriter<File>, block: &PaxBlock) -> io::Result<()> {
    w.write_all(&(block.row_count as u32).to_le_bytes())?;
    for &key in &block.keys {
        w.write_all(&key.to_le_bytes())?;
    }
    for &d in &block.deleted {
        w.write_all(&[d as u8])?;
    }
    for col in &block.columns {
        write_column_block(w, col)?;
    }
    Ok(())
}

/// LZ4 鍒楀帇缂╅槇鍊硷紙瀛楄妭锛夆€?浣庝簬姝ゅ€间笉鍘嬬缉
const LZ4_COMPRESS_THRESHOLD: usize = 512;
/// 鍘嬬缉鏈€灏忔敹鐩婃瘮 鈥?鍘嬬缉鍚?> 姝ゆ瘮渚嬪垯淇濈暀鍘熷鏁版嵁
const LZ4_MIN_RATIO: f64 = 0.85;

fn write_column_block(w: &mut BufWriter<File>, col: &ColumnBlock) -> io::Result<()> {
    // 鍏堝簭鍒楀寲鍒楁暟鎹埌涓存椂 buffer
    let mut raw_col = Vec::new();
    raw_col.extend_from_slice(&(col.data.len() as u32).to_le_bytes());

    let enc_tag: u32 = match &col.encoding {
        crate::storage::columnar_store::Encoding::Plain => 0,
        crate::storage::columnar_store::Encoding::BitPacked { .. } => 1,
        crate::storage::columnar_store::Encoding::RLE { .. } => 2,
        crate::storage::columnar_store::Encoding::Dictionary { .. } => 3,
    };
    raw_col.extend_from_slice(&enc_tag.to_le_bytes());

    // 涓存椂 buffer 鍐欏垪鍊?    let mut cv_buf: Vec<u8> = Vec::with_capacity(col.data.len() * 12);
    for cv in &col.data {
        write_cv_to_vec(&mut cv_buf, cv);
    }
    raw_col.extend_from_slice(&cv_buf);

    for &b in &col.null_bitmap {
        raw_col.push(b as u8);
    }

    match &col.zone_map {
        Some(zm) => {
            raw_col.push(1u8);
            write_cv_to_vec(&mut raw_col, &zm.min);
            write_cv_to_vec(&mut raw_col, &zm.max);
            raw_col.extend_from_slice(&(zm.null_count as u64).to_le_bytes());
            raw_col.extend_from_slice(&(zm.distinct_count as u64).to_le_bytes());
        }
        None => {
            raw_col.push(0u8);
        }
    }

    // 灏濊瘯 LZ4 鍘嬬缉
    if raw_col.len() >= LZ4_COMPRESS_THRESHOLD {
        let compressed = lz4_flex::compress(&raw_col);
        let ratio = compressed.len() as f64 / raw_col.len() as f64;
        if ratio < LZ4_MIN_RATIO {
            // 鍘嬬缉鏈夋晥锛氬啓 enc_tag=4(LZ4) + 鍘熷闀垮害 + 鍘嬬缉鏁版嵁
            w.write_all(&4u32.to_le_bytes())?; // enc_tag = LZ4
            w.write_all(&(raw_col.len() as u32).to_le_bytes())?; // 瑙ｅ帇澶у皬
            w.write_all(&(compressed.len() as u32).to_le_bytes())?; // 鍘嬬缉澶у皬
            w.write_all(&compressed)?;
            return Ok(());
        }
    }

    // 鏈帇缂╋細鐩存帴鍐欏師濮嬫暟鎹?    w.write_all(&raw_col)?;
    Ok(())
}

/// 鍐?ColumnValue 鍒?Vec<u8>
fn write_cv_to_vec(buf: &mut Vec<u8>, cv: &ColumnValue) {
    match cv {
        ColumnValue::Null => buf.push(CV_NULL),
        ColumnValue::Int64(v) => {
            buf.push(CV_INT64);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        ColumnValue::Float64(v) => {
            buf.push(CV_FLOAT64);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        ColumnValue::String(s) => {
            buf.push(CV_STRING);
            let sb = s.as_bytes();
            buf.extend_from_slice(&(sb.len() as u32).to_le_bytes());
            buf.extend_from_slice(sb);
        }
        ColumnValue::Bool(b) => {
            buf.push(CV_BOOL);
            buf.push(*b as u8);
        }
    }
}

fn write_cv(w: &mut BufWriter<File>, cv: &ColumnValue) -> io::Result<()> {
    match cv {
        ColumnValue::Null => w.write_all(&[CV_NULL]),
        ColumnValue::Int64(v) => {
            w.write_all(&[CV_INT64])?;
            w.write_all(&v.to_le_bytes())
        }
        ColumnValue::Float64(v) => {
            w.write_all(&[CV_FLOAT64])?;
            w.write_all(&v.to_le_bytes())
        }
        ColumnValue::String(s) => {
            w.write_all(&[CV_STRING])?;
            let sb = s.as_bytes();
            w.write_all(&(sb.len() as u32).to_le_bytes())?;
            w.write_all(sb)
        }
        ColumnValue::Bool(b) => {
            w.write_all(&[CV_BOOL])?;
            w.write_all(&[*b as u8])
        }
    }
}

/// 浠庢枃浠惰涓€涓?PaxBlock
#[allow(dead_code)]
fn read_pax_block(r: &mut File, num_columns: usize) -> io::Result<PaxBlock> {
    let mut buf4 = [0u8; 4];
    r.read_exact(&mut buf4)?;
    let row_count = u32::from_le_bytes(buf4) as usize;

    let mut keys = Vec::with_capacity(row_count);
    let mut buf8 = [0u8; 8];
    for _ in 0..row_count {
        r.read_exact(&mut buf8)?;
        keys.push(i64::from_le_bytes(buf8));
    }

    let mut deleted = vec![false; row_count];
    let mut buf1 = [0u8; 1];
    for i in 0..row_count {
        r.read_exact(&mut buf1)?;
        deleted[i] = buf1[0] != 0;
    }

    let mut columns = Vec::with_capacity(num_columns);
    for _ in 0..num_columns {
        columns.push(read_column_block(r)?);
    }

    Ok(PaxBlock {
        keys,
        columns,
        deleted,
        row_count,
        bloom: None,
        evicted: false,
    })
}

#[allow(dead_code)]
fn read_column_block(r: &mut File) -> io::Result<ColumnBlock> {
    let mut buf4 = [0u8; 4];
    let mut buf1 = [0u8; 1];
    let mut buf8 = [0u8; 8];

    r.read_exact(&mut buf4)?;
    let data_count = u32::from_le_bytes(buf4) as usize;

    r.read_exact(&mut buf4)?;
    let _encoding = u32::from_le_bytes(buf4);

    let mut data = Vec::with_capacity(data_count);
    for _ in 0..data_count {
        data.push(read_cv(r)?);
    }

    let mut null_bitmap = vec![false; data_count];
    for i in 0..data_count {
        r.read_exact(&mut buf1)?;
        null_bitmap[i] = buf1[0] != 0;
    }

    r.read_exact(&mut buf1)?;
    let zone_map = if buf1[0] == 1 {
        let min = read_cv(r)?;
        let max = read_cv(r)?;
        r.read_exact(&mut buf8)?;
        let null_count = u64::from_le_bytes(buf8) as usize;
        r.read_exact(&mut buf8)?;
        let distinct_count = u64::from_le_bytes(buf8) as usize;
        Some(ZoneMap {
            min,
            max,
            null_count,
            distinct_count,
        })
    } else {
        None
    };

    Ok(ColumnBlock {
        data,
        null_bitmap,
        zone_map,
        encoding: crate::storage::columnar_store::Encoding::Plain,
        row_count: data_count,
    })
}

#[allow(dead_code)]
fn read_cv(r: &mut File) -> io::Result<ColumnValue> {
    let mut buf1 = [0u8; 1];
    let mut buf4 = [0u8; 4];
    let mut buf8 = [0u8; 8];
    r.read_exact(&mut buf1)?;
    match buf1[0] {
        CV_NULL => Ok(ColumnValue::Null),
        CV_INT64 => {
            r.read_exact(&mut buf8)?;
            Ok(ColumnValue::Int64(i64::from_le_bytes(buf8)))
        }
        CV_FLOAT64 => {
            r.read_exact(&mut buf8)?;
            Ok(ColumnValue::Float64(f64::from_le_bytes(buf8)))
        }
        CV_STRING => {
            r.read_exact(&mut buf4)?;
            let slen = u32::from_le_bytes(buf4) as usize;
            let mut sbytes = vec![0u8; slen];
            r.read_exact(&mut sbytes)?;
            Ok(ColumnValue::String(
                String::from_utf8(sbytes).map_err(io::Error::other)?,
            ))
        }
        CV_BOOL => {
            r.read_exact(&mut buf1)?;
            Ok(ColumnValue::Bool(buf1[0] != 0))
        }
        _ => Ok(ColumnValue::Null),
    }
}

// 鈹€鈹€ mmap slice 瑙ｆ瀽鍑芥暟锛堥浂鎷疯礉璇诲彇锛?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 浠庡瓧鑺傚垏鐗囪В鏋?PaxBlock锛岃繑鍥?(block, consumed_bytes)
#[allow(dead_code)]
fn read_pax_block_from_slice(data: &[u8], num_columns: usize) -> io::Result<(PaxBlock, usize)> {
    let mut pos = 0;

    // row_count: u32
    if data.len() < 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "block too small",
        ));
    }
    let row_count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    pos += 4;

    // keys: i64 脳 row_count
    let keys_size = row_count * 8;
    if data.len() < pos + keys_size {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "keys truncated"));
    }
    let mut keys = Vec::with_capacity(row_count);
    for i in 0..row_count {
        let off = pos + i * 8;
        keys.push(i64::from_le_bytes([
            data[off],
            data[off + 1],
            data[off + 2],
            data[off + 3],
            data[off + 4],
            data[off + 5],
            data[off + 6],
            data[off + 7],
        ]));
    }
    pos += keys_size;

    // deleted: u8 脳 row_count
    if data.len() < pos + row_count {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "deleted truncated",
        ));
    }
    let deleted: Vec<bool> = (0..row_count).map(|i| data[pos + i] != 0).collect();
    pos += row_count;

    // columns
    let mut columns = Vec::with_capacity(num_columns);
    for _ in 0..num_columns {
        let (col, consumed) = read_column_block_from_slice(&data[pos..])?;
        pos += consumed;
        columns.push(col);
    }

    Ok((
        PaxBlock {
            keys,
            columns,
            deleted,
            row_count,
            bloom: None,
            evicted: false,
        },
        pos,
    ))
}

/// 浠庡瓧鑺傚垏鐗囪В鏋?ColumnBlock锛岃繑鍥?(column_block, consumed_bytes)
/// 鏀寔 LZ4 鍘嬬缉鍒?(enc_tag=4) 鍜屾湭鍘嬬缉鍒?(enc_tag=0-3)
#[allow(dead_code)]
fn read_column_block_from_slice(data: &[u8]) -> io::Result<(ColumnBlock, usize)> {
    let mut pos = 0;

    // data_count: u32
    let data_count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    pos += 4;

    // encoding: u32
    let enc_tag = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    pos += 4;

    // LZ4 鍘嬬缉鍒?    if enc_tag == 4 {
        // 瑙ｅ帇澶у皬
        let raw_size = u32::from_le_bytes([data[pos], data[pos+1], data[pos+2], data[pos+3]]) as usize;
        pos += 4;
        // 鍘嬬缉澶у皬
        let compressed_size = u32::from_le_bytes([data[pos], data[pos+1], data[pos+2], data[pos+3]]) as usize;
        pos += 4;
        // 鍘嬬缉鏁版嵁
        let compressed = &data[pos..pos + compressed_size];
        pos += compressed_size;

        // LZ4 瑙ｅ帇
        let raw = lz4_flex::decompress(compressed, raw_size)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        // 浠庤В鍘嬪悗鐨勬暟鎹В鏋愬垪锛堥€掑綊璋冪敤锛屼絾 enc_tag 宸茬粡琚秷璐逛簡锛?        return parse_uncompressed_column(&raw, data_count);
    }

    // 鏈帇缂╁垪锛氱洿鎺ヨВ鏋?    parse_uncompressed_column_from_pos(data, data_count, &mut pos).map(|col| (col, pos))
}

/// 浠庡凡瑙ｅ帇鐨勫瓧鑺傚垏鐗囪В鏋愬垪
fn parse_uncompressed_column(raw: &[u8], data_count: usize) -> io::Result<(ColumnBlock, usize)> {
    let mut pos = 0;

    // ColumnValue 脳 data_count
    let mut col_data = Vec::with_capacity(data_count);
    for _ in 0..data_count {
        let (cv, consumed) = read_cv_from_slice(&raw[pos..])?;
        pos += consumed;
        col_data.push(cv);
    }

    // null_bitmap: u8 脳 data_count
    let null_bitmap: Vec<bool> = (0..data_count).map(|i| raw[pos + i] != 0).collect();
    pos += data_count;

    // zone_map: u8 flag + optional data
    let has_zm = raw[pos] != 0;
    pos += 1;
    let zone_map = if has_zm {
        let (min, c1) = read_cv_from_slice(&raw[pos..])?;
        pos += c1;
        let (max, c2) = read_cv_from_slice(&raw[pos..])?;
        pos += c2;
        let null_count = u64::from_le_bytes(raw[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        let distinct_count = u64::from_le_bytes(raw[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        Some(ZoneMap {
            min,
            max,
            null_count,
            distinct_count,
        })
    } else {
        None
    };

    Ok((
        ColumnBlock {
            data: col_data,
            null_bitmap,
            zone_map,
            encoding: crate::storage::columnar_store::Encoding::Plain,
            row_count: data_count,
        },
        pos,
    ))
}

/// 浠庡師濮嬩綅缃В鏋愭湭鍘嬬缉鍒楋紙鐢ㄤ簬闈炲帇缂╄矾寰勶級
fn parse_uncompressed_column_from_pos(data: &[u8], data_count: usize, pos: &mut usize) -> io::Result<ColumnBlock> {
    let mut col_data = Vec::with_capacity(data_count);
    for _ in 0..data_count {
        let (cv, consumed) = read_cv_from_slice(&data[*pos..])?;
        *pos += consumed;
        col_data.push(cv);
    }

    let null_bitmap: Vec<bool> = (0..data_count).map(|i| data[*pos + i] != 0).collect();
    *pos += data_count;

    let has_zm = data[*pos] != 0;
    *pos += 1;
    let zone_map = if has_zm {
        let (min, c1) = read_cv_from_slice(&data[*pos..])?;
        *pos += c1;
        let (max, c2) = read_cv_from_slice(&data[*pos..])?;
        *pos += c2;
        let null_count = u64::from_le_bytes(data[*pos..*pos + 8].try_into().unwrap()) as usize;
        *pos += 8;
        let distinct_count = u64::from_le_bytes(data[*pos..*pos + 8].try_into().unwrap()) as usize;
        *pos += 8;
        Some(ZoneMap {
            min,
            max,
            null_count,
            distinct_count,
        })
    } else {
        None
    };

    Ok(ColumnBlock {
        data: col_data,
        null_bitmap,
        zone_map,
        encoding: crate::storage::columnar_store::Encoding::Plain,
        row_count: data_count,
    })
}

/// 浠庡瓧鑺傚垏鐗囪В鏋?ColumnValue锛岃繑鍥?(cv, consumed_bytes)
#[allow(dead_code)]
fn read_cv_from_slice(data: &[u8]) -> io::Result<(ColumnValue, usize)> {
    match data[0] {
        CV_NULL => Ok((ColumnValue::Null, 1)),
        CV_INT64 => {
            let v = i64::from_le_bytes(data[1..9].try_into().unwrap());
            Ok((ColumnValue::Int64(v), 9))
        }
        CV_FLOAT64 => {
            let v = f64::from_le_bytes(data[1..9].try_into().unwrap());
            Ok((ColumnValue::Float64(v), 9))
        }
        CV_STRING => {
            let slen = u32::from_le_bytes(data[1..5].try_into().unwrap()) as usize;
            let s = String::from_utf8(data[5..5 + slen].to_vec()).map_err(io::Error::other)?;
            Ok((ColumnValue::String(s), 5 + slen))
        }
        CV_BOOL => Ok((ColumnValue::Bool(data[1] != 0), 2)),
        _ => Ok((ColumnValue::Null, 1)),
    }
}

impl PaxBackend {
    /// 澧為噺鎸佷箙鍖?鈥?鍙埛鑴忓潡鍒板閲忔枃浠?    ///
    /// 姣斿叏閲?save() 蹇?10-1000 鍊嶏紙鍙啓淇敼鐨勫潡锛屼笉閲嶅啓鏁翠釜鏂囦欢锛?    /// 鑴忓潡瓒呰繃闃堝€兼椂鑷姩閫€鍖栦负鍏ㄩ噺 save
    pub fn save_incremental(&self, path: &Path) -> PksResult<()> {
        let _ = std::fs::create_dir_all(path);
        let mut tables = self
            .tables
            .write()
            .map_err(|e| PksError::InvalidOperation(format!("write lock: {}", e)))?;

        for (name, table) in tables.iter_mut() {
            // 鍏堝埛缂撳啿鍖?            if !table.buffer.is_empty() {
                table.flush_buffer();
            }
            if !table.buffer_compact.is_empty() {
                table.flush_buffer_compact();
            }

            let pax_path = path.join(format!("{}.pax", name));
            let total_blocks = table.blocks.len();
            let dirty_blocks = table.block_dirty.dirty_blocks();

            if dirty_blocks.is_empty() {
                continue; // 鏃犺剰鍧楋紝璺宠繃
            }

            // 濡傛灉鑴忓潡瓒呰繃闃堝€硷紝閫€鍖栦负鍏ㄩ噺 save
            if self.incremental.should_merge() || !pax_path.exists() {
                let fnames = table.field_names.clone();
                table.flush_to_file(&pax_path, &fnames)?;
                table.dirty.reset();
                table.block_dirty.reset();
                self.incremental.reset();
                self.incremental.remove_delta(&pax_path).ok();
                self.incremental_stats.lock().record_full(total_blocks);
            } else {
                // 澧為噺鍐欙細鍙啓鑴忓潡鍒?.pax_delta
                let fnames = table.field_names.clone();
                self.incremental.write_delta(&pax_path, total_blocks as u32, |w, block_idx| {
                    if let Some(block) = table.blocks.get(block_idx) {
                        write_pax_block(w, block)
                    } else {
                        Ok(())
                    }
                }).map_err(|e| PksError::StorageError(format!("澧為噺鍐欏け璐? {}", e)))?;

                table.block_dirty.reset();
                self.incremental_stats.lock().record_incremental(dirty_blocks.len(), total_blocks);
            }
        }

        // 鎴柇 WAL
        self.wal.checkpoint().map_err(|e| {
            PksError::StorageError(format!("WAL checkpoint 澶辫触: {}", e))
        })?;

        Ok(())
    }

    /// 鑾峰彇澧為噺妫€鏌ョ偣缁熻
    pub fn incremental_stats(&self) -> IncrementalStats {
        self.incremental_stats.lock().clone()
    }

    /// 鎻愬崌 Warm 鍧楀洖 Hot锛堟壂鎻忓墠璋冪敤锛?    fn promote_warm_blocks(&self, table: &str) {
        let mut tables = self.tables.write().unwrap();
        if let Some(t) = tables.get_mut(table) {
            for block_idx in 0..t.blocks.len() {
                if t.blocks.get(block_idx).map_or(false, |b| b.evicted) {
                    t.ensure_block_hot(block_idx);
                }
            }
        }
    }

    /// 鑾峰彇琛ㄧ殑鍒嗗眰瀛樺偍缁熻
    pub fn tiered_stats(&self, table: &str) -> Option<crate::storage::tiered_store::TieredStats> {
        let tables = self.tables.read().unwrap();
        tables.get(table).map(|t| t.tiered_stats())
    }

    /// 灏嗘墍鏈夎〃 flush 鍒扮鐩?    /// 鎸佷箙鍖栨墍鏈夎〃鍒扮鐩?+ WAL checkpoint
    ///
    /// 娴佺▼锛?    ///   1. 鎵€鏈夎〃 flush_to_file() 鈫?.pax 鏂囦欢锛堝熀纭€蹇収锛?    ///   2. 閲嶇疆姣忓紶琛ㄧ殑 DirtyBitmap
    ///   3. 娓呴櫎澧為噺鏂囦欢
    ///   4. 鎴柇 WAL 鏂囦欢锛堝閲忓凡鍖呭惈鍦?.pax 涓級
    pub fn save(&self, path: &Path) -> PksResult<()> {
        // 纭繚鏁版嵁鐩綍瀛樺湪
        let _ = std::fs::create_dir_all(path);

        let mut tables = self
            .tables
            .write()
            .map_err(|e| PksError::InvalidOperation(format!("write lock: {}", e)))?;
        for (name, table) in tables.iter_mut() {
            let pax_path = path.join(format!("{}.pax", name));
            let fnames = table.field_names.clone();
            table.flush_to_file(&pax_path, &fnames)?;
            // Checkpoint 鎴愬姛锛岄噸缃剰鏍囪
            table.dirty.reset();
            table.block_dirty.reset();
            // 娓呴櫎澧為噺鏂囦欢锛堝叏閲忓凡鍖呭惈鎵€鏈夋暟鎹級
            self.incremental.remove_delta(&pax_path).ok();
        }
        self.incremental.reset();

        // 鎴柇 WAL锛堝閲忔暟鎹凡鍒峰埌 .pax锛?        self.wal.checkpoint().map_err(|e| {
            PksError::StorageError(format!("WAL checkpoint 澶辫触: {}", e))
        })?;

        Ok(())
    }
}

// ========================================================================
// 娴嬭瘯
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{FieldDef, FieldType};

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

        // 鎻掑叆瓒呰繃 BLOCK_SIZE 琛岋紝瑙﹀彂鏃嬭浆
        for i in 0..2000i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }

        // 浠庡垪寮忓潡涓偣鏌?        let row = backend.get("users", 500).unwrap().unwrap();
        assert_eq!(row.key, 500);
        assert_eq!(row.get("name").unwrap().as_str(), Some("user_500"));

        // 浠庣紦鍐插尯涓偣鏌?        let row = backend.get("users", 1999).unwrap().unwrap();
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

        // 鍙 name 鍜?age 涓ゅ垪
        let rows = backend
            .scan_projected("users", &["name".into(), "age".into()])
            .unwrap();
        assert_eq!(rows.len(), 100);
        // 鎶曞奖鍚庡彧鏈?2 鍒?        assert_eq!(rows[0].values.len(), 2);
    }

    #[test]
    fn test_pax_update() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();

        backend.insert("users", 1, make_user_values(1)).unwrap();
        // 鍒锋柊鍒板垪寮忓潡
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
