//! ColumnarTable 查询与统计面（自 mod.rs 1:1 下沉）：列/行读取、谓词扫描、聚合、finalize。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use super::super::block::{BLOCK_SIZE, ColumnBlock};
use super::super::types::Encoding;
use super::super::types::{Aggregation, ColumnType, ColumnValue, compare_values};
use super::super::zone_map::ZoneMap;

use super::{BlockStats, ColumnFilter, ColumnarTable, ColumnDef, ColumnarSchema, DEFAULT_FLUSH_INTERVAL};

impl ColumnarTable {

    /// 获取指定列的值
    pub fn get_column(&self, col_name: &str) -> Option<&Vec<ColumnBlock>> {
        self.columns.get(col_name)
    }

    /// 获取指定行的所有列值
    pub fn get_row(&self, row_idx: usize) -> Option<HashMap<String, ColumnValue>> {
        if row_idx >= self.row_count {
            return None;
        }
        // 块不保证均匀满（逐行 insert → 每次Flush一块1行；批量 → 每块 BLOCK_SIZE 行）。
        // 按 (block, offset) 定位须经各列块前缀和求全局行号——所有列的块行数
        // 布局一致（同次 flush 同切分），取首列定位。
        let first_col = self.schema.columns.first()?;
        let blocks = self.columns.get(&first_col.name)?;
        let mut remaining = row_idx;
        let mut located: Option<(usize, usize)> = None;
        for (bi, block) in blocks.iter().enumerate() {
            let n = block.row_count;
            if remaining < n {
                located = Some((bi, remaining));
                break;
            }
            remaining -= n;
        }
        let (block_idx, offset) = located?;

        let mut result = HashMap::new();
        for col_def in &self.schema.columns {
            if let Some(blocks) = self.columns.get(&col_def.name)
                && let Some(block) = blocks.get(block_idx)
                && let Some(value) = block.get(offset)
            {
                result.insert(col_def.name.clone(), value.clone());
                continue;
            }
            result.insert(col_def.name.clone(), ColumnValue::Null);
        }
        Some(result)
    }

    /// 向量化列扫描：扫描指定列的所有数据
    pub fn scan_column(&self, col_name: &str) -> Vec<ColumnValue> {
        if let Some(blocks) = self.columns.get(col_name) {
            let total: usize = blocks.iter().map(|b| b.row_count).sum();
            let mut result = Vec::with_capacity(total);
            for block in blocks {
                for i in 0..block.row_count {
                    if let Some(v) = block.get(i) {
                        result.push(v);
                    }
                }
            }
            result
        } else {
            vec![]
        }
    }

    /// 向量化过滤扫描：返回满足条件的行号
    pub fn filter_scan<F>(&self, col_name: &str, predicate: F) -> Vec<usize>
    where
        F: Fn(&ColumnValue) -> bool,
    {
        if let Some(blocks) = self.columns.get(col_name) {
            let mut result = Vec::new();
            let mut base = 0usize;
            for block in blocks {
                // H22/COL1 修复：移除无用的 zone_map 占位符。
                // 由于 predicate 是任意闭包，无法反推探测值做剪枝。
                // 如需 zone map 剪枝，请使用 filter_scan_with_range。
                for i in 0..block.row_count {
                    if let Some(val) = block.get(i)
                        && predicate(&val)
                    {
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

    /// H22/COL1 修复：带 Zone Map 范围剪枝的过滤扫描
    ///
    /// 利用列块的 min/max 统计信息跳过不可能包含目标范围的块，
    /// 减少不必要的逐行扫描。适用于范围查询场景。
    pub fn filter_scan_with_range(
        &self,
        col_name: &str,
        low: &ColumnValue,
        high: &ColumnValue,
    ) -> Vec<usize> {
        if let Some(blocks) = self.columns.get(col_name) {
            let mut result = Vec::new();
            let mut base = 0usize;
            for block in blocks {
                // Zone Map 剪枝：如果块范围与查询范围无交集，跳过整个块
                if let Some(ref zm) = block.zone_map
                    && !zm.overlaps_range(low, high)
                {
                    base += block.row_count;
                    continue;
                }
                for i in 0..block.row_count {
                    if let Some(val) = block.get(i) {
                        // 逐行检查值是否在 [low, high] 范围内
                        let in_range = match (val.as_f64(), low.as_f64(), high.as_f64()) {
                            (Some(v), Some(lo), Some(hi)) => v >= lo && v <= hi,
                            _ => true, // 非数值类型保守处理
                        };
                        if in_range {
                            result.push(base + i);
                        }
                    }
                }
                base += block.row_count;
            }
            result
        } else {
            vec![]
        }
    }

    /// 多列联合过滤
    pub fn multi_column_filter(&self, filters: &[ColumnFilter<'_>]) -> Vec<usize> {
        if filters.is_empty() {
            return (0..self.row_count).collect();
        }

        // 逐列过滤取交集
        let mut result: Option<Vec<usize>> = None;
        for (col_name, predicate) in filters {
            let matched = self.filter_scan(col_name, |v| predicate(v));
            result = Some(match result {
                None => matched,
                Some(prev) => {
                    let set: HashSet<usize> = matched.into_iter().collect();
                    prev.into_iter().filter(|r| set.contains(r)).collect()
                }
            });
        }
        result.unwrap_or_default()
    }

    /// 聚合计算（快路径：直接在 TypedColumn slice 上操作，零物化）
    ///
    /// - Count/CountNonNull：用 row_count/null_bitmap，零值扫描
    /// - Sum/Avg：I64/F64 slice 直接迭代求和
    /// - Min/Max：I64/F64 slice 直接迭代取极值，保留原类型
    /// - CountDistinct：需逐行 value_distinct_key（唯一需要物化的路径）
    pub fn aggregate(&self, col_name: &str, agg: &Aggregation) -> Option<ColumnValue> {
        let blocks = self.columns.get(col_name)?;

        match agg {
            Aggregation::Count => {
                let total: usize = blocks.iter().map(|b| b.row_count).sum();
                Some(ColumnValue::I64(total as i64))
            }

            Aggregation::CountNonNull => {
                let total: usize = blocks.iter().map(|b| b.count_non_null()).sum();
                Some(ColumnValue::I64(total as i64))
            }

            Aggregation::Sum => {
                let total: f64 = blocks.iter().map(|b| b.sum_numeric()).sum();
                Some(ColumnValue::F64(total))
            }

            Aggregation::Avg => {
                let sum: f64 = blocks.iter().map(|b| b.sum_numeric()).sum();
                let count: usize = blocks.iter().map(|b| b.count_non_null()).sum();
                if count == 0 {
                    None
                } else {
                    Some(ColumnValue::F64(sum / count as f64))
                }
            }

            Aggregation::Min => blocks
                .iter()
                .filter_map(|b| b.min_value())
                .min_by(compare_values),

            Aggregation::Max => blocks
                .iter()
                .filter_map(|b| b.max_value())
                .max_by(compare_values),

            Aggregation::CountDistinct => {
                use super::super::block::value_distinct_key;
                let mut distinct: HashSet<u64> = HashSet::new();
                for block in blocks {
                    for i in 0..block.row_count {
                        if !block.null_bitmap.get(i).copied().unwrap_or(false)
                            && let Some(v) = block.data.get(i)
                        {
                            distinct.insert(value_distinct_key(&v));
                        }
                    }
                }
                Some(ColumnValue::I64(distinct.len() as i64))
            }
        }
    }

    /// Finalize：归一化所有未 finalize 的块 + 计算 Zone Map + 自动编码
    pub fn finalize(&mut self) {
        for blocks in self.columns.values_mut() {
            for block in blocks.iter_mut() {
                block.finalize();
                block.compute_zone_map_and_encode();
            }
        }
    }

    /// 行数
    pub fn row_count(&self) -> usize {
        self.row_count
    }

    /// 列统计
    pub fn column_stats(&self, col_name: &str) -> Vec<BlockStats> {
        if let Some(blocks) = self.columns.get(col_name) {
            blocks
                .iter()
                .map(|b| BlockStats {
                    row_count: b.row_count,
                    encoding: b.encoding.clone(),
                    zone_map: b.zone_map.clone(),
                })
                .collect()
        } else {
            vec![]
        }
    }
}
