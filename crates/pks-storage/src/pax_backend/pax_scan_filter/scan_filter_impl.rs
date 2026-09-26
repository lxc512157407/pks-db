use super::*;
pub(super) use super::PaxTable;
impl super::PaxTable {
    // ---- Aeris Filter 候选块筛选 ----

    /// 从过滤条件中提取 key 范围，查询 Aeris Filter 获取候选块索引列表
    pub(crate) fn aeris_candidate_blocks(&self, filters: &HashMap<String, Value>) -> Vec<usize> {
        let (key_low, key_high) = crate::pax_backend::utils::extract_key_range(filters);
        if let (Some(low), Some(high)) = (key_low, key_high) {
            self.aeris.query_range(low, high)
        } else if let Some(low) = key_low {
            self.aeris.query_range(low, i64::MAX)
        } else if let Some(high) = key_high {
            self.aeris.query_range(i64::MIN, high)
        } else {
            (0..self.blocks.len()).collect()
        }
    }

    // ---- 预计算过滤列索引 ----

    /// 将过滤条件中的字段名映射为列索引，值经 `protocol::parse_filter` 解析为 `FilterOp`。
    ///
    /// **等值与范围都保留**：裸值 `{col: v}` → `Eq`，对象 `{col: {"$gte": n}}` → `Ge` 等。
    /// （此前仅保留等值、范围交 ZoneMap 块级剪枝——但块剪枝只跳块、不在块内逐行过滤，
    ///  导致范围查询整块返回 = 错误全表。现统一在 `scalar_scan_block` 逐行 eval。）
    pub(crate) fn precompute_filter_specs(
        &self,
        filters: &HashMap<String, Value>,
    ) -> Vec<(usize, FilterOp)> {
        filters
            .iter()
            .filter_map(|(name, val)| {
                self.field_index
                    .get(name)
                    .map(|&idx| (idx, pks_common::protocol_types::parse_filter(name, val)))
            })
            .collect()
    }

    // ---- Bloom Filter 快速排除 ----

    /// 检查块的布隆过滤器是否能排除该块（存在肯定不在的字符串值时返回 true）
    ///
    /// 值形态：等值字符串直接判；`$in` 对象（身份组注入的
    /// `{"_pks_owner": {"$in": [...]}}`）逐元素判——全部元素都被 bloom
    /// 排除才排除该块（OR 语义，与 FilterOp::In 求值一致）；其它形态不排除。
    pub(crate) fn bloom_rejects_block(
        block: &crate::pax_backend::pax_blocks::PaxBlock,
        filters: &HashMap<String, Value>,
    ) -> bool {
        let bloom = match block.bloom {
            Some(ref b) => b,
            None => return false,
        };
        filters.iter().any(|(name, val)| {
            if !bloom.has_field(name) {
                return false;
            }
            match val {
                Value::String(s) => !bloom.might_contain(name, s),
                Value::Object(obj) => match obj.get("$in") {
                    Some(serde_json::Value::Array(arr)) => arr.iter().all(|v| {
                        v.as_str().is_none_or(|s| !bloom.might_contain(name, s))
                    }),
                    _ => false,
                },
                _ => false,
            }
        })
    }

    // ---- 行值组装 ----

    /// 从块的指定行偏移量组装 SmallVec<CompactValue> 值向量
    pub(crate) fn assemble_row_values(
        block: &crate::pax_backend::pax_blocks::PaxBlock,
        offset: usize,
        num_fields: usize,
    ) -> smallvec::SmallVec<[CompactValue; 8]> {
        let mut values = smallvec::SmallVec::with_capacity(num_fields);
        for ci in 0..num_fields {
            let cv = if ci < block.columns.len() {
                crate::pax_backend::pax_blocks::column_get_compact(&block.columns[ci], offset)
            } else {
                CompactValue::Null
            };
            values.push(cv);
        }
        values
    }

    /// 投影版行组装：只读 col_indices 指定的列（过滤+投影组合扫描用）
    pub(crate) fn assemble_row_values_projected(
        block: &crate::pax_backend::pax_blocks::PaxBlock,
        offset: usize,
        col_indices: &[usize],
    ) -> SmallVec<[CompactValue; 8]> {
        let mut values = SmallVec::with_capacity(col_indices.len());
        for &ci in col_indices {
            let cv = if ci < block.columns.len() {
                crate::pax_backend::pax_blocks::column_get_compact(&block.columns[ci], offset)
            } else {
                CompactValue::Null
            };
            values.push(cv);
        }
        values
    }

    /// 根据投影规格组装输出行值（有投影裁列，无投影读全列）
    #[inline]
    pub(crate) fn assemble_row_for_output(
        block: &crate::pax_backend::pax_blocks::PaxBlock,
        offset: usize,
        num_fields: usize,
        proj: Option<&ProjectionSpec>,
    ) -> SmallVec<[CompactValue; 8]> {
        match proj {
            Some(spec) => Self::assemble_row_values_projected(block, offset, &spec.col_indices),
            None => Self::assemble_row_values(block, offset, num_fields),
        }
    }

    // ---- SIMD 向量化过滤路径 ----

    /// 当只有单个 Int64 过滤条件时，使用 SIMD 指令加速过滤
    /// 返回 None 表示不适用 SIMD 路径（列索引越界）
    #[allow(dead_code)] // eq 特化已被 simd_scan_block_op 泛化覆盖；保留单条件快路径
    pub(crate) fn simd_scan_block(
        block: &crate::pax_backend::pax_blocks::PaxBlock,
        col_idx: usize,
        target: i64,
        field_names_arc: &Arc<Vec<String>>,
        num_fields: usize,
        proj: Option<&ProjectionSpec>,
    ) -> Option<Vec<Row>> {
        if col_idx >= block.columns.len() {
            return None;
        }
        let matched = crate::pax_backend::utils::simd_filter_i64_eq(&block.columns[col_idx], target);
        let out_names = proj.map(|p| &p.field_names_arc).unwrap_or(field_names_arc);
        let mut rows = Vec::new();
        for offset in matched {
            if offset >= block.row_count || block.deleted[offset] {
                continue;
            }
            rows.push(Row {
                key: block.keys[offset],
                field_names: Arc::clone(out_names),
                values: Self::assemble_row_for_output(block, offset, num_fields, proj),
            });
        }
        Some(rows)
    }

    /// SIMD 快路径：根据 FilterOp 选择对应的 SIMD 比较操作
    /// 支持 Eq/Ne/Gt/Gte/Lt/Lte（阈值可精确表示为 i64 时），其他返回 None
    pub(crate) fn simd_scan_block_op(
        block: &crate::pax_backend::pax_blocks::PaxBlock,
        col_idx: usize,
        op: &FilterOp,
        field_names_arc: &Arc<Vec<String>>,
        num_fields: usize,
        proj: Option<&ProjectionSpec>,
    ) -> Option<Vec<Row>> {
        use crate::pax_backend::utils::{SimdCmp, simd_filter_i64};

        if col_idx >= block.columns.len() {
            return None;
        }

        // plan28：Decimal128 列不走 i64 SIMD——回退路径逐行 as_i64 拿的是
        // unscaled 值（250.00 → 25000），与探针直接 i64 比较会错 10^scale 倍
        // （$eq 250 匹配不上 25000；$gt 方向性碰巧对但值错）。
        // 交回 scalar 路径，eval_filter_op 的 as_f64 已 scale 感知。
        if matches!(
            block.columns[col_idx].data,
            crate::columnar_store::types::TypedColumn::Decimal128(..)
        ) {
            return None;
        }

        // 将 FilterOp 映射到 (target_i64, SimdCmp)，非数值操作返回 None
        let (target, cmp) = match op {
            FilterOp::Eq(v) => (v.as_i64()?, SimdCmp::Eq),
            FilterOp::Ne(v) => (v.as_i64()?, SimdCmp::Ne),
            FilterOp::Gt(n) => {
                // f64 → i64，截断检查：非整数不走 SIMD
                if n.fract() != 0.0 || !n.is_finite() {
                    return None;
                }
                (*n as i64, SimdCmp::Gt)
            }
            FilterOp::Gte(n) => {
                if n.fract() != 0.0 || !n.is_finite() {
                    return None;
                }
                (*n as i64, SimdCmp::Gte)
            }
            FilterOp::Lt(n) => {
                if n.fract() != 0.0 || !n.is_finite() {
                    return None;
                }
                (*n as i64, SimdCmp::Lt)
            }
            FilterOp::Lte(n) => {
                if n.fract() != 0.0 || !n.is_finite() {
                    return None;
                }
                (*n as i64, SimdCmp::Lte)
            }
            _ => return None, // In/Nin/Like/Like/IsNull/Exists/Regex/Between 等不支持
        };

        let matched = simd_filter_i64(&block.columns[col_idx], target, cmp);
        let out_names = proj.map(|p| &p.field_names_arc).unwrap_or(field_names_arc);
        let mut rows = Vec::new();
        for offset in matched {
            if offset >= block.row_count || block.deleted[offset] {
                continue;
            }
            rows.push(Row {
                key: block.keys[offset],
                field_names: Arc::clone(out_names),
                values: Self::assemble_row_for_output(block, offset, num_fields, proj),
            });
        }
        Some(rows)
    }

    // ---- 标量回退过滤路径 ----

    /// 逐行检查所有过滤条件（等值 + 范围），适用于多条件或非 Int64 类型。
    /// 每个过滤条件经 `eval_filter_op` 对列内 `ColumnValue`（转 CompactValue）求值。
    pub(crate) fn scalar_scan_block(
        block: &crate::pax_backend::pax_blocks::PaxBlock,
        filter_specs: &[(usize, FilterOp)],
        field_names_arc: &Arc<Vec<String>>,
        num_fields: usize,
        proj: Option<&ProjectionSpec>,
    ) -> Vec<Row> {
        let out_names = proj.map(|p| &p.field_names_arc).unwrap_or(field_names_arc);
        let mut block_rows = Vec::new();
        for offset in 0..block.row_count {
            if block.deleted[offset] {
                continue;
            }
            let matched = filter_specs.iter().all(|(col_idx, op)| {
                if *col_idx < block.columns.len() && offset < block.columns[*col_idx].row_count {
                    // Q9: column_get_compact 直达 CompactValue，绕过 ColumnValue 28 变体 enum
                    let cv =
                        crate::pax_backend::pax_blocks::column_get_compact(&block.columns[*col_idx], offset);
                    pks_common::backend_utils::eval_filter_op(&cv, op)
                } else {
                    false
                }
            });
            if matched {
                block_rows.push(Row {
                    key: block.keys[offset],
                    field_names: Arc::clone(out_names),
                    values: Self::assemble_row_for_output(block, offset, num_fields, proj),
                });
            }
        }
        block_rows
    }

    // ---- 逻辑表达式逐行过滤路径（P4: OR/AND/NOT/NOR 支持）----

    /// 逐行求值完整逻辑表达式（$or/$and/$nor/$not + 普通条件混合）
    ///
    /// 比标量路径慢（每行物化 Row），但正确处理跨列逻辑算子。
    /// 逻辑算子由 `row_matches_filters` → `eval_logical_op` 统一求值。
    pub(crate) fn scalar_scan_block_logical(
        block: &crate::pax_backend::pax_blocks::PaxBlock,
        filters: &HashMap<String, Value>,
        field_names_arc: &Arc<Vec<String>>,
        num_fields: usize,
        proj: Option<&ProjectionSpec>,
    ) -> Vec<Row> {
        let out_names = proj.map(|p| &p.field_names_arc).unwrap_or(field_names_arc);
        let mut rows = Vec::new();
        for offset in 0..block.row_count {
            if block.deleted.get(offset).copied().unwrap_or(false) {
                continue;
            }
            // 物化当前行用于逻辑表达式求值（逻辑算子需要全行字段查找）
            let values = Self::assemble_row_values(block, offset, num_fields);
            let row = Row {
                key: block.keys[offset],
                field_names: Arc::clone(field_names_arc),
                values,
            };
            if crate::pax_backend::utils::row_matches_filters(&row, filters) {
                // 投影：匹配后只保留投影列（逻辑路径仍读全列用于求值，输出时裁列）
                if let Some(spec) = proj {
                    rows.push(Row {
                        key: row.key,
                        field_names: Arc::clone(out_names),
                        values: Self::assemble_row_values_projected(
                            block,
                            offset,
                            &spec.col_indices,
                        ),
                    });
                } else {
                    rows.push(row);
                }
            }
        }
        rows
    }

    // ---- 单块扫描编排 ----

    /// 扫描单个块：依次执行 zone map 过滤、Bloom Filter 排除、SIMD 向量化、标量回退
    pub(crate) fn scan_single_block(
        &self,
        block_idx: usize,
        filter_specs: &[(usize, FilterOp)],
        filters: &HashMap<String, Value>,
        field_names_arc: &Arc<Vec<String>>,
        num_fields: usize,
        proj: Option<&ProjectionSpec>,
    ) -> Vec<Row> {
        let block = &self.blocks[block_idx];
        // P4: 含逻辑算子（$or/$and/$nor/$not）时跳过 zone_map 块裁剪（保守不漏），
        // 改用逐行全表达式求值路径
        if has_logical_ops(filters) {
            return Self::scalar_scan_block_logical(
                block,
                filters,
                field_names_arc,
                num_fields,
                proj,
            );
        }
        if !crate::pax_backend::utils::block_may_match(block, filters, &self.field_index) {
            return Vec::new();
        }
        if Self::bloom_rejects_block(block, filters) {
            return Vec::new();
        }
        // SIMD 快路径：单个 Int64 条件（Eq/Ne/Gt/Gte/Lt/Lte）
        if filter_specs.len() == 1 {
            let (col_idx, op) = &filter_specs[0];
            if let Some(rows) =
                Self::simd_scan_block_op(block, *col_idx, op, field_names_arc, num_fields, proj)
            {
                return rows;
            }
        }
        Self::scalar_scan_block(block, filter_specs, field_names_arc, num_fields, proj)
    }

    // ---- 缓冲区过滤扫描 ----

    /// 扫描写缓冲区（未旋转的行），返回满足过滤条件的行
    pub(crate) fn scan_buffer_filtered(&self, filters: &HashMap<String, Value>) -> Vec<Row> {
        self.scan_buffer_filtered_impl(filters, None)
    }

    /// 扫描写缓冲区（未旋转的行），返回满足过滤条件的行（支持投影裁列）
    pub(crate) fn scan_buffer_filtered_projected(
        &self,
        filters: &HashMap<String, Value>,
        proj: &ProjectionSpec,
    ) -> Vec<Row> {
        self.scan_buffer_filtered_impl(filters, Some(proj))
    }

    pub(crate) fn scan_buffer_filtered_impl(
        &self,
        filters: &HashMap<String, Value>,
        proj: Option<&ProjectionSpec>,
    ) -> Vec<Row> {
        // plan28：Decimal 列在 buffer（字符串形态）与 block（Decimal128 形态）
        // 下的过滤语义须一致——否则攒批旋转前后 $gt/$lt 结果漂移。
        // 按 schema 归一（与 scan_all/projected_rows_from_buffers 同一方法）。
        let dec_cols = self.decimal_col_scales();
        // F64 列字符串归一（含 ±inf，2026-09-13；与 scan_all 同规则）——
        // buffer 行的 'INF' 字符串须先转 F64(inf) 再过 eq 过滤。
        let f64_cols = self.f64_col_indexes();
        let mut rows = Vec::new();
        for (key, vals) in &self.buffer {
            let mut row = crate::pax_backend::utils::vec_values_to_row(*key, vals, &self.field_names);
            super::PaxTable::normalize_decimal_row(&dec_cols, &mut row);
            super::PaxTable::normalize_f64_string_row(&f64_cols, &mut row);
            if crate::pax_backend::utils::row_matches_filters(&row, filters) {
                rows.push(match proj {
                    Some(spec) => project_row(&row, spec),
                    None => row,
                });
            }
        }
        // buffer_compact（CompactValue 二进制路径）
        let field_names_arc = &self.field_names_arc;
        for (key, cvs) in &self.buffer_compact {
            let mut row = crate::pax_backend::utils::compact_slice_to_row(*key, cvs, field_names_arc);
            super::PaxTable::normalize_decimal_row(&dec_cols, &mut row);
            super::PaxTable::normalize_f64_string_row(&f64_cols, &mut row);
            if crate::pax_backend::utils::row_matches_filters(&row, filters) {
                rows.push(match proj {
                    Some(spec) => project_row(&row, spec),
                    None => row,
                });
            }
        }
        rows
    }
}
