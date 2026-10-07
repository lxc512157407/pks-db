use super::*;
/// PAX 块：行旋转后的列式存储单元
#[derive(Clone)]
pub struct PaxBlock {
    /// 主键数组 [block 内的 key]
    pub keys: Vec<i64>,
    /// 每列一个 ColumnBlock，按 field_index 索引
    pub columns: Vec<ColumnBlock>,
    /// 删除标记（true = 已删除）
    pub deleted: Vec<bool>,
    /// 行数
    pub row_count: usize,
    /// 块级 Bloom Filter — 快速排除不包含目标值的块
    pub bloom: Option<FieldBloomFilters>,
    /// 是否已被 TieredStore 淘汰（数据在 Warm 层）
    pub evicted: bool,
    /// M2: 缓存的内存估算（register 时算一次，避免每次 estimate 全列扫描）
    pub estimated_size: usize,
    /// 块内主键升序标记（plan61 P0.3-②，块内二分前提）。
    /// true = keys 非降序 ⇒ PK 范围可用 `partition_point` 收窄行区间。
    /// 设定点 = 排序下刷产块（flush_buffer/flush_buffer_compact/
    /// insert_compact_batch 的 sort 分支、rotate/bulk/recluster 全局序产块）；
    /// `register_block` 对未标记块做 O(n) 检测兜底（盘载旧块/无序到达）。
    /// 删除标记不影响有序性（软删不挪 key）。**内存态，不落盘**——v5 格式
    /// 零变更，重启后由 register 检测恢复。
    pub sorted_by_pk: bool,
}

impl PaxBlock {
    /// 创建新的空 PAX 块
    pub fn new(num_columns: usize) -> Self {
        PaxBlock {
            keys: Vec::with_capacity(BLOCK_SIZE),
            columns: (0..num_columns).map(|_| ColumnBlock::new()).collect(),
            deleted: vec![false; BLOCK_SIZE],
            row_count: 0,
            bloom: None,
            evicted: false,
            estimated_size: 0,
            sorted_by_pk: false,
        }
    }

    /// 从行缓冲区旋转生成 PaxBlock
    pub fn rotate_from_rows(
        rows: &[(i64, HashMap<String, Value>)],
        field_names: &[String],
    ) -> Self {
        let num_rows = rows.len();
        let num_cols = field_names.len();
        let mut block = PaxBlock::new(num_cols);
        block.row_count = num_rows;

        // 初始化列
        block.keys = rows.iter().map(|(k, _)| *k).collect();
        block.deleted = vec![false; num_rows];

        // 按列拆分
        let mut bloom = FieldBloomFilters::new();
        for (col_idx, field_name) in field_names.iter().enumerate() {
            let col = &mut block.columns[col_idx];

            for (_, values) in rows.iter() {
                let cv = match values.get(field_name) {
                    Some(v) => super::utils::json_to_column_value(v),
                    None => ColumnValue::Null,
                };

                if let ColumnValue::Str(s) = &cv {
                    bloom.insert(field_name, s, num_rows as u32);
                }

                col.push(cv);
            }

            // 计算 zone_map
            col.finalize();
            col.compute_zone_map();
        }

        block.bloom = Some(bloom);
        block
    }

    /// 批量扫描：列数据直接旋转成行，零中间分配
    pub fn scan_rows(&self, field_names: &[String]) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.row_count);
        let num_cols = field_names.len();
        let field_names_arc = Arc::new(field_names.to_vec());

        for offset in 0..self.row_count {
            if self.deleted[offset] {
                continue;
            }
            let mut values = smallvec::SmallVec::with_capacity(num_cols);
            for col_idx in 0..num_cols {
                let cv = if col_idx < self.columns.len() {
                    column_get_compact(&self.columns[col_idx], offset)
                } else {
                    CompactValue::Null
                };
                values.push(cv);
            }
            rows.push(Row {
                key: self.keys[offset],
                field_names: Arc::clone(&field_names_arc),
                values,

             system_values: std::collections::HashMap::new(),

             });
        }

        rows
    }

    /// 批量投影扫描：只读目标列，列数据直接旋转成行
    pub fn scan_rows_projected(&self, col_indices: &[usize], proj_fields: &[String]) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.row_count);
        let num_proj = col_indices.len();
        let field_names_arc = Arc::new(proj_fields.to_vec());

        for offset in 0..self.row_count {
            if self.deleted[offset] {
                continue;
            }
            let mut values = smallvec::SmallVec::with_capacity(num_proj);
            for &col_idx in col_indices {
                let cv = if col_idx < self.columns.len() {
                    column_get_compact(&self.columns[col_idx], offset)
                } else {
                    CompactValue::Null
                };
                values.push(cv);
            }
            rows.push(Row {
                key: self.keys[offset],
                field_names: Arc::clone(&field_names_arc),
                values,

             system_values: std::collections::HashMap::new(),

             });
        }

        rows
    }

    /// 点查：从指定行读取所有列，组装成 Row
    pub fn get_row(&self, offset: usize, field_names: &Arc<Vec<String>>) -> Option<Row> {
        if offset >= self.row_count || self.deleted[offset] {
            return None;
        }
        let key = self.keys[offset];
        let mut values = smallvec::smallvec![];
        for (col_idx, _fname) in field_names.iter().enumerate() {
            let cv = if col_idx < self.columns.len() {
                column_get_compact(&self.columns[col_idx], offset)
            } else {
                CompactValue::Null
            };
            values.push(cv);
        }
        Some(Row {
            key,
            field_names: Arc::clone(field_names),
            values,

         system_values: std::collections::HashMap::new(),

         })
    }

    /// 点查（投影窄化）：从指定行只读取 `col_indices` 列出的列，组装成 field_names=proj_fields 子集的 Row。
    ///
    /// 冷区点查窄化（plan ②，2026-10-07）：`SELECT a,b FROM t WHERE pk=?` 之类查询
    /// 只需少数列，原 `get_row` 会物化整行所有列（PAX 列存全部列读一遍）。
    /// 本方法只读取投影列索引，减少 PAX 列存的列读取量（延迟物化下沉到块级点查）。
    /// `proj_fields` 必须与 `col_indices` 一一对应（同顺序、同长度），由调用方（PaxTable）保证。
    pub fn get_row_projected(
        &self,
        offset: usize,
        col_indices: &[usize],
        proj_fields: &Arc<Vec<String>>,
    ) -> Option<Row> {
        if offset >= self.row_count || self.deleted[offset] {
            return None;
        }
        let key = self.keys[offset];
        let mut values = smallvec::SmallVec::with_capacity(col_indices.len());
        for &col_idx in col_indices {
            let cv = if col_idx < self.columns.len() {
                column_get_compact(&self.columns[col_idx], offset)
            } else {
                CompactValue::Null
            };
            values.push(cv);
        }
        Some(Row {
            key,
            field_names: Arc::clone(proj_fields),
            values,

         system_values: std::collections::HashMap::new(),

         })
    }
}
