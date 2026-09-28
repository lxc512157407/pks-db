//! 过滤规划与行组装（自 scan_filter_impl.rs 1:1 下沉）：候选块/规格预计算/bloom/组装。

pub(super) use super::PaxTable;
use super::*;
impl super::PaxTable {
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
                    Some(serde_json::Value::Array(arr)) => arr
                        .iter()
                        .all(|v| v.as_str().is_none_or(|s| !bloom.might_contain(name, s))),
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
}
