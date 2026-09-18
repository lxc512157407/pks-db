//! scan_filtered 子函数拆分模块
//!
//! 将 PaxTable::scan_filtered 中的各逻辑块提取为独立方法，
//! 每个子函数不超过 30 行，保持原有业务逻辑不变。

use pks_common::value::{CompactValue, Row};
use pks_common::protocol_types::FilterOp;
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

/// 过滤+投影组合时的投影规格。
///
/// - `col_indices`: 投影列在 PaxBlock.columns 中的索引（按 fields 顺序）
/// - `field_names_arc`: 投影后的字段名列表（替代全列 field_names_arc）
///
/// 用于 `scan_filtered_projected`：WHERE 过滤后只组装投影列，跳过不关心的列。
/// 过滤条件的列索引（filter_specs）独立于投影列——过滤直接读 block.columns[col_idx]，
/// 与行组装解耦，因此投影不会影响过滤正确性。
pub struct ProjectionSpec {
    pub col_indices: Vec<usize>,
    pub field_names_arc: Arc<Vec<String>>,
}

impl super::PaxTable {
    // ---- Aeris Filter 候选块筛选 ----

    /// 从过滤条件中提取 key 范围，查询 Aeris Filter 获取候选块索引列表
    pub(super) fn aeris_candidate_blocks(&self, filters: &HashMap<String, Value>) -> Vec<usize> {
        let (key_low, key_high) = super::utils::extract_key_range(filters);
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
    pub(super) fn precompute_filter_specs(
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
    fn bloom_rejects_block(
        block: &super::pax_blocks::PaxBlock,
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
    fn assemble_row_values(
        block: &super::pax_blocks::PaxBlock,
        offset: usize,
        num_fields: usize,
    ) -> smallvec::SmallVec<[CompactValue; 8]> {
        let mut values = smallvec::SmallVec::with_capacity(num_fields);
        for ci in 0..num_fields {
            let cv = if ci < block.columns.len() {
                super::pax_blocks::column_get_compact(&block.columns[ci], offset)
            } else {
                CompactValue::Null
            };
            values.push(cv);
        }
        values
    }

    /// 投影版行组装：只读 col_indices 指定的列（过滤+投影组合扫描用）
    fn assemble_row_values_projected(
        block: &super::pax_blocks::PaxBlock,
        offset: usize,
        col_indices: &[usize],
    ) -> SmallVec<[CompactValue; 8]> {
        let mut values = SmallVec::with_capacity(col_indices.len());
        for &ci in col_indices {
            let cv = if ci < block.columns.len() {
                super::pax_blocks::column_get_compact(&block.columns[ci], offset)
            } else {
                CompactValue::Null
            };
            values.push(cv);
        }
        values
    }

    /// 根据投影规格组装输出行值（有投影裁列，无投影读全列）
    #[inline]
    fn assemble_row_for_output(
        block: &super::pax_blocks::PaxBlock,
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
    fn simd_scan_block(
        block: &super::pax_blocks::PaxBlock,
        col_idx: usize,
        target: i64,
        field_names_arc: &Arc<Vec<String>>,
        num_fields: usize,
        proj: Option<&ProjectionSpec>,
    ) -> Option<Vec<Row>> {
        if col_idx >= block.columns.len() {
            return None;
        }
        let matched = super::utils::simd_filter_i64_eq(&block.columns[col_idx], target);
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
    fn simd_scan_block_op(
        block: &super::pax_blocks::PaxBlock,
        col_idx: usize,
        op: &FilterOp,
        field_names_arc: &Arc<Vec<String>>,
        num_fields: usize,
        proj: Option<&ProjectionSpec>,
    ) -> Option<Vec<Row>> {
        use super::utils::{SimdCmp, simd_filter_i64};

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
    fn scalar_scan_block(
        block: &super::pax_blocks::PaxBlock,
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
                        super::pax_blocks::column_get_compact(&block.columns[*col_idx], offset);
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
    fn scalar_scan_block_logical(
        block: &super::pax_blocks::PaxBlock,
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
            if super::utils::row_matches_filters(&row, filters) {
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
    pub(super) fn scan_single_block(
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
        if !super::utils::block_may_match(block, filters, &self.field_index) {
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
    pub(super) fn scan_buffer_filtered(&self, filters: &HashMap<String, Value>) -> Vec<Row> {
        self.scan_buffer_filtered_impl(filters, None)
    }

    /// 扫描写缓冲区（未旋转的行），返回满足过滤条件的行（支持投影裁列）
    pub(super) fn scan_buffer_filtered_projected(
        &self,
        filters: &HashMap<String, Value>,
        proj: &ProjectionSpec,
    ) -> Vec<Row> {
        self.scan_buffer_filtered_impl(filters, Some(proj))
    }

    fn scan_buffer_filtered_impl(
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
            let mut row = super::utils::vec_values_to_row(*key, vals, &self.field_names);
            super::PaxTable::normalize_decimal_row(&dec_cols, &mut row);
            super::PaxTable::normalize_f64_string_row(&f64_cols, &mut row);
            if super::utils::row_matches_filters(&row, filters) {
                rows.push(match proj {
                    Some(spec) => project_row(&row, spec),
                    None => row,
                });
            }
        }
        // buffer_compact（CompactValue 二进制路径）
        let field_names_arc = &self.field_names_arc;
        for (key, cvs) in &self.buffer_compact {
            let mut row = super::utils::compact_slice_to_row(*key, cvs, field_names_arc);
            super::PaxTable::normalize_decimal_row(&dec_cols, &mut row);
            super::PaxTable::normalize_f64_string_row(&f64_cols, &mut row);
            if super::utils::row_matches_filters(&row, filters) {
                rows.push(match proj {
                    Some(spec) => project_row(&row, spec),
                    None => row,
                });
            }
        }
        rows
    }
}

/// 将全列行投影为只含投影列的新行（用于缓冲区扫描后的裁列）
fn project_row(row: &Row, spec: &ProjectionSpec) -> Row {
    let mut values = SmallVec::with_capacity(spec.col_indices.len());
    // 构建 field_name → index 映射（row.field_names 与 spec.col_indices 索引空间不同）
    let name_to_val_idx: HashMap<&str, usize> = row
        .field_names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i))
        .collect();
    for field in spec.field_names_arc.iter() {
        let cv = name_to_val_idx
            .get(field.as_str())
            .and_then(|&idx| row.values.get(idx).cloned())
            .unwrap_or(CompactValue::Null);
        values.push(cv);
    }
    Row {
        key: row.key,
        field_names: Arc::clone(&spec.field_names_arc),
        values,
    }
}

/// 检测 filters 中是否包含逻辑算子键（$or/$and/$nor/$not）
///
/// 含逻辑算子时，块级 zone_map 裁剪无法正确处理（AND 语义不适用），
/// 需切换到逐行全表达式求值路径。
fn has_logical_ops(filters: &HashMap<String, Value>) -> bool {
    filters
        .keys()
        .any(|k| matches!(k.as_str(), "$or" | "$and" | "$nor" | "$not"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pax_backend::pax_blocks::PaxBlock;

    /// 构造含 _pks_owner 字符串列的真实块（rotate_from_rows 同生产路径
    /// 建 bloom + zone_map），owner 值为给定的两个身份。
    fn block_with_owners(a: &str, b: &str) -> PaxBlock {
        let rows = vec![
            (1i64, HashMap::from([("_pks_owner".to_string(), serde_json::json!(a))])),
            (2i64, HashMap::from([("_pks_owner".to_string(), serde_json::json!(b))])),
        ];
        let fields = vec!["_pks_owner".to_string()];
        PaxBlock::rotate_from_rows(&rows, &fields)
    }

    fn in_filter(values: &[&str]) -> HashMap<String, Value> {
        HashMap::from([(
            "_pks_owner".to_string(),
            serde_json::json!({ "$in": values }),
        )])
    }

    /// 身份组 $in：组内任一 owner 在 bloom 中 → 不排除块（OR 语义）。
    /// bloom 无假阴性，成员真在场则 might_contain 必真——本断言确定性成立。
    #[test]
    fn bloom_in_filter_keeps_block_when_any_member_present() {
        let block = block_with_owners("t1:alice", "t1:bob");
        let filters = in_filter(&["t1:bob", "t1:mallory"]);
        assert!(!super::super::PaxTable::bloom_rejects_block(&block, &filters));
    }

    /// 身份组 $in：全组成员都不在 bloom 中 → 排除块。
    #[test]
    fn bloom_in_filter_rejects_block_when_all_members_absent() {
        let block = block_with_owners("t1:alice", "t1:bob");
        let filters = in_filter(&["t1:mallory", "t1:eve"]);
        assert!(super::super::PaxTable::bloom_rejects_block(&block, &filters));
    }

    /// 等值字符串（v1 单 owner）：不在 bloom → 排除块（既有行为回归锚）。
    #[test]
    fn bloom_eq_string_absent_rejects_block() {
        let block = block_with_owners("t1:alice", "t1:bob");
        let filters = HashMap::from([(
            "_pks_owner".to_string(),
            serde_json::json!("t1:mallory"),
        )]);
        assert!(super::super::PaxTable::bloom_rejects_block(&block, &filters));
    }

    /// 等值字符串在场 → 不排除；无 bloom 字段的过滤键 → 不排除。
    #[test]
    fn bloom_eq_string_present_keeps_block() {
        let block = block_with_owners("t1:alice", "t1:bob");
        let filters = HashMap::from([(
            "_pks_owner".to_string(),
            serde_json::json!("t1:alice"),
        )]);
        assert!(!super::super::PaxTable::bloom_rejects_block(&block, &filters));
        // 其它键不在 bloom（has_field=false）→ 不能拿来排除
        let filters = HashMap::from([("other_col".to_string(), serde_json::json!("x"))]);
        assert!(!super::super::PaxTable::bloom_rejects_block(&block, &filters));
    }
}

// ========================================================================
// 第十二批洼地清偿：scan 过滤内层直调面。
//
// bloom 无滤镜短路 / $in 全排除与 OR 语义 / SIMD 单条件快路径与 op 分派
// （含 fract 非整数回退、Decimal 回退、In 不支持）/ 标量路径缺列 false /
// 逻辑路径投影输出——外层 scan 编排正常路由到不了或低频的臂。
// ========================================================================
#[cfg(test)]
mod r23_scan_filter_direct_tests {
    use super::*;
    use crate::columnar_store::types::TypedColumn;
    use crate::columnar_store::{ColumnBlock, Encoding};
    use crate::pax_backend::pax_blocks::PaxBlock;
    use pks_bitcask::bloom::FieldBloomFilters;
    use std::sync::Arc;

    fn names() -> Arc<Vec<String>> {
        Arc::new(vec!["id".to_string(), "name".to_string()])
    }

    fn i64_block(vals: Vec<i64>, deleted: Vec<bool>) -> PaxBlock {
        let n = vals.len();
        PaxBlock {
            keys: (1..=n as i64).collect(),
            columns: vec![ColumnBlock {
                data: TypedColumn::I64(Arc::new(vals)),
                pending: Vec::new(),
                null_bitmap: vec![false; n],
                zone_map: None,
                encoding: Encoding::Plain,
                row_count: n,
            }],
            deleted,
            row_count: n,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        }
    }

    fn spec_of(json: serde_json::Value) -> Vec<(usize, pks_common::protocol_types::FilterOp)> {
        vec![(0, pks_common::protocol_types::parse_filter("id", &json))]
    }

    #[test]
    fn r23_bloom_none_and_in_arms() {
        // bloom 缺位 → 恒不排除（短路臂）
        let block = i64_block(vec![1, 2], vec![false; 2]);
        let filters = HashMap::from([("owner".to_string(), serde_json::json!("alice"))]);
        assert!(!super::super::PaxTable::bloom_rejects_block(&block, &filters));

        // 带 bloom：等值命中不排除 / 未命中排除 / $in 全排除与 OR 语义 /
        // $in 非字符串元素按"不在"计 / 非 $in 对象不排除
        let mut bf = FieldBloomFilters::new();
        bf.insert("owner", "alice", 8);
        let mut block = i64_block(vec![1, 2], vec![false; 2]);
        block.bloom = Some(bf);
        let t = super::super::PaxTable::bloom_rejects_block;
        assert!(!t(&block, &HashMap::from([("owner".to_string(), serde_json::json!("alice"))])));
        assert!(t(&block, &HashMap::from([("owner".to_string(), serde_json::json!("ghost"))])));
        assert!(t(&block, &HashMap::from([(
            "owner".to_string(),
            serde_json::json!({"$in": ["g1", "g2"]})
        )])));
        assert!(!t(&block, &HashMap::from([(
            "owner".to_string(),
            serde_json::json!({"$in": ["alice", "g1"]})
        )])));
        assert!(t(&block, &HashMap::from([(
            "owner".to_string(),
            serde_json::json!({"$in": [1, 2]})
        )])));
        assert!(!t(&block, &HashMap::from([(
            "owner".to_string(),
            serde_json::json!({"$gte": 1})
        )])));
    }

    #[test]
    fn r23_assemble_missing_col_null() {
        let block = i64_block(vec![7], vec![false]);
        // 列数 < 字段数：缺列 Null（109）
        let full = super::super::PaxTable::assemble_row_values(&block, 0, 2);
        assert!(matches!(full[1], CompactValue::Null));
        // 投影版：越界列索引 Null（124-128）
        let proj_vals =
            super::super::PaxTable::assemble_row_values_projected(&block, 0, &[0, 5]);
        assert!(matches!(proj_vals[1], CompactValue::Null));
        // 编排：proj Some 走投影版 / None 走全列（142-144）
        let spec = ProjectionSpec {
            col_indices: vec![0],
            field_names_arc: Arc::new(vec!["id".to_string()]),
        };
        assert_eq!(
            super::super::PaxTable::assemble_row_for_output(&block, 0, 2, Some(&spec)).len(),
            1
        );
        assert_eq!(
            super::super::PaxTable::assemble_row_for_output(&block, 0, 1, None).len(),
            1
        );
    }

    #[test]
    fn r23_simd_scan_block_paths() {
        let nm = names();
        // 命中 + deleted 行剔除
        let block = i64_block(vec![5, 6, 5], vec![false, true, false]);
        let rows = super::super::PaxTable::simd_scan_block(&block, 0, 5, &nm, 1, None)
            .expect("i64 列应走 SIMD");
        assert_eq!(rows.iter().map(|r| r.key).collect::<Vec<_>>(), vec![1, 3]);
        // 列索引越界 → None（161-163）
        assert!(super::super::PaxTable::simd_scan_block(&block, 9, 5, &nm, 1, None).is_none());
        // proj Some：输出行用投影字段名（165/174）
        let spec = ProjectionSpec {
            col_indices: vec![0],
            field_names_arc: Arc::new(vec!["p".to_string()]),
        };
        let rows = super::super::PaxTable::simd_scan_block(&block, 0, 5, &nm, 1, Some(&spec))
            .expect("proj 路径");
        assert_eq!(rows[0].field_names.as_ref(), &vec!["p".to_string()]);
    }

    #[test]
    fn r23_simd_op_dispatch_matrix() {
        let nm = names();
        let block = i64_block(vec![1, 2, 3, 4], vec![false; 4]);
        let run = |op: pks_common::protocol_types::FilterOp| {
            super::super::PaxTable::simd_scan_block_op(&block, 0, &op, &nm, 1, None)
        };
        // Eq/Ne/Gt/Gte/Lt/Lte 六比较臂
        assert_eq!(run(pks_common::protocol_types::parse_filter("id", &serde_json::json!(2)))
            .unwrap()[0]
            .key, 2);
        assert_eq!(run(pks_common::protocol_types::parse_filter("id", &serde_json::json!({"$ne": 2})))
            .unwrap()
            .len(), 3);
        assert_eq!(run(pks_common::protocol_types::parse_filter("id", &serde_json::json!({"$gt": 2.0})))
            .unwrap()
            .len(), 2);
        assert_eq!(run(pks_common::protocol_types::parse_filter("id", &serde_json::json!({"$gte": 2.0})))
            .unwrap()
            .len(), 3);
        assert_eq!(run(pks_common::protocol_types::parse_filter("id", &serde_json::json!({"$lt": 3.0})))
            .unwrap()
            .len(), 2);
        assert_eq!(run(pks_common::protocol_types::parse_filter("id", &serde_json::json!({"$lte": 3.0})))
            .unwrap()
            .len(), 3);
        // 非整数阈值 → 回退 None（213-215）
        assert!(run(pks_common::protocol_types::parse_filter("id", &serde_json::json!({"$gt": 2.5}))).is_none());
        // In 不支持 SIMD → None（236）
        assert!(run(pks_common::protocol_types::parse_filter("id", &serde_json::json!({"$in": [1, 2]}))).is_none());
        // Decimal128 列 → None（200-205）
        let mut dec_block = i64_block(vec![1], vec![false]);
        dec_block.columns[0].data = TypedColumn::Decimal128(Arc::new(vec![100i128]), 2);
        assert!(super::super::PaxTable::simd_scan_block_op(
            &dec_block, 0,
            &pks_common::protocol_types::parse_filter("id", &serde_json::json!(1)),
            &nm, 1, None,
        )
        .is_none());
    }

    #[test]
    fn r23_scalar_missing_col_and_logical_proj() {
        let nm = names();
        let block = i64_block(vec![5, 6], vec![false, false]);
        // 过滤列越界 → 逐行 false（278-280）→ 空集
        let out = super::super::PaxTable::scalar_scan_block(
            &block,
            &[(9, pks_common::protocol_types::parse_filter("id", &serde_json::json!(5)))],
            &nm, 1, None,
        );
        assert!(out.is_empty(), "缺列过滤应全不匹配");
        // 正常匹配
        let out = super::super::PaxTable::scalar_scan_block(
            &block,
            &[(0, pks_common::protocol_types::parse_filter("id", &serde_json::json!(5)))],
            &nm, 1, None,
        );
        assert_eq!(out.iter().map(|r| r.key).collect::<Vec<_>>(), vec![1]);

        // 逻辑路径 + 投影输出（321-330）；deleted 短表 get 兜底（309-310）
        let mut short = i64_block(vec![5, 6, 5], vec![false]);
        short.deleted = vec![false];
        let spec = ProjectionSpec {
            col_indices: vec![0],
            field_names_arc: Arc::new(vec!["p".to_string()]),
        };
        let rows = super::super::PaxTable::scalar_scan_block_logical(
            &short,
            &HashMap::from([(
                "$or".to_string(),
                serde_json::json!([{"id": 5}, {"id": 6}]),
            )]),
            &nm, 1, Some(&spec),
        );
        assert_eq!(rows.len(), 3, "deleted 短表按 get 兜底不剪行");
        assert_eq!(rows[0].field_names.as_ref(), &vec!["p".to_string()]);
    }
}
