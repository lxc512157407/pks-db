//! 列存表 (Columnar Table) — 表定义与数据操作
//!
//! 包含表模式定义、列存表的 CRUD 操作、
//! 向量化扫描、过滤、聚合计算等功能。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::block::{BLOCK_SIZE, ColumnBlock};
use super::types::Encoding;
use super::types::{Aggregation, ColumnType, ColumnValue, compare_values};
use super::zone_map::ZoneMap;

/// 默认 flush 间隔：100ms
/// 高并发时 100ms 攒大批量（高效），低并发时 100ms 攒小批量（低延迟）
/// 自动适配批量大小，只需一个变量
const DEFAULT_FLUSH_INTERVAL: Duration = Duration::from_millis(100);

/// 列过滤谓词：(列名, 谓词函数)
pub type ColumnFilter<'a> = (String, Box<dyn Fn(&ColumnValue) -> bool + 'a>);

// ========================================================================
// 表模式定义
// ========================================================================

/// 列存表定义
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnarSchema {
    pub table_name: String,
    pub columns: Vec<ColumnDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: String,
    pub col_type: ColumnType,
    pub nullable: bool,
    /// VECTOR 列的权威维度（plan59：dim 由列 schema 表达——`column_value.rs` Vector
    /// 变体注释的落点）。非 VECTOR 列恒 `None`；VECTOR 列建表时必填（>0），
    /// 插入校验按此定维。serde 默认缺省 = None，旧序列化 schema 反序列化兼容。
    #[serde(default)]
    pub dim: Option<u32>,
}

/// 块统计信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockStats {
    pub row_count: usize,
    pub encoding: Encoding,
    pub zone_map: Option<ZoneMap>,
}
// ========================================================================
// 列存表
// ========================================================================

/// 列存表
pub struct ColumnarTable {
    pub schema: ColumnarSchema,
    /// 列名 → 列块列表
    columns: HashMap<String, Vec<ColumnBlock>>,
    /// 当前行数
    row_count: usize,
    /// 写缓冲（列格式：每列一个 Vec，flush 时零转置直接取走）
    write_buffer_cols: Vec<Vec<ColumnValue>>,
    /// buffer 中当前行数
    buffer_row_count: usize,
    /// 上次 flush 时间点
    last_flush: Instant,
    /// flush 间隔（可配置，默认100ms）
    flush_interval: Duration,
}

// ========================================================================
// 第十四批洼地清偿：insert_batch_compact 并行批写（空批早退 / 越界值忽略 /
// 多 chunk 转置合并 / get_column 视图）。
// ========================================================================
#[cfg(test)]
mod r25_insert_batch_compact_tests {
    use super::*;
    use crate::columnar_store::ColumnValue;

    fn schema2() -> ColumnarSchema {
        ColumnarSchema {
            table_name: "t".into(),
            columns: vec![
                ColumnDef {
                    name: "id".into(),
                    col_type: ColumnType::I64,
                    nullable: false,
                    dim: None,
                },
                ColumnDef {
                    name: "name".into(),
                    col_type: ColumnType::I64,
                    nullable: true,
                    dim: None,
                },
            ],
        }
    }

    fn row(a: i64, b: i64) -> Vec<ColumnValue> {
        vec![ColumnValue::I64(a), ColumnValue::I64(b)]
    }

    /// 空批早退（220-222）+ 单 chunk 批写 + 越界值忽略（247-249）。
    #[test]
    fn r25_batch_basic_and_guards() {
        let mut t = ColumnarTable::new(schema2());
        t.insert_batch_compact(vec![]);
        assert_eq!(t.row_count(), 0, "空批零影响");

        let mut rows = vec![row(1, 10), row(2, 20)];
        // 第三个值越界（n_cols=2）→ 忽略臂
        rows.push(vec![ColumnValue::I64(3), ColumnValue::I64(30), ColumnValue::I64(99)]);
        t.insert_batch_compact(rows);
        assert_eq!(t.row_count(), 3, "三行入账");
        let id = t.get_column("id").expect("id 列存在");
        let total: usize = id.iter().map(|b| b.row_count).sum();
        assert_eq!(total, 3, "id 列块行数守恒");
        assert!(t.get_column("ghost").is_none(), "未知列 None");
    }

    /// 多 chunk（>BLOCK_SIZE 行）转置 + 按列重归类合并（262-273）。
    #[test]
    fn r25_multi_chunk_merge() {
        let mut t = ColumnarTable::new(schema2());
        let n = BLOCK_SIZE + 5; // 强制两个 chunk
        let rows: Vec<Vec<ColumnValue>> = (0..n).map(|i| row(i as i64, i as i64 + 1)).collect();
        t.insert_batch_compact(rows);
        assert_eq!(t.row_count(), n, "跨 chunk 行数守恒");
        for name in ["id", "name"] {
            let col = t.get_column(name).expect(name);
            let total: usize = col.iter().map(|b| b.row_count).sum();
            assert_eq!(total, n, "{name} 列跨 chunk 守恒");
            // chunk 内块各自 zone map 编码完备
            assert!(
                col.iter().all(|b| b.zone_map.is_some()),
                "{name} 每 chunk 块应有 zone map"
            );
        }
    }
}

impl ColumnarTable {
    pub fn new(schema: ColumnarSchema) -> Self {
        let n_cols = schema.columns.len();
        let mut columns = HashMap::new();
        for col in &schema.columns {
            columns.entry(col.name.clone()).or_insert_with(Vec::new);
        }
        ColumnarTable {
            schema,
            columns,
            row_count: 0,
            write_buffer_cols: (0..n_cols).map(|_| Vec::new()).collect(),
            buffer_row_count: 0,
            last_flush: Instant::now(),
            flush_interval: DEFAULT_FLUSH_INTERVAL,
        }
    }

    /// 配置 flush 间隔（高并发可调大攒更大批量，低延迟场景可调小）
    pub fn set_flush_interval(&mut self, interval: Duration) {
        self.flush_interval = interval;
    }

    /// 插入一行（列格式 buffer：直接按列索引追加，零转置）
    ///
    /// 每条立即 flush（保证读路径可见性）。适用于低频单条插入。
    ///
    /// **批量场景请用 [`insert_batch`](Self::insert_batch)**：
    /// insert_row 每条触发 flush_buffer → rayon 构建一次 ColumnBlock，
    /// N 行 = N 次 rayon fork-join。insert_batch 一次性并行构建，吞吐高 ~500x。
    pub fn insert_row(&mut self, row: HashMap<String, ColumnValue>) {
        for (i, col) in self.schema.columns.iter().enumerate() {
            let val = row.get(&col.name).cloned().unwrap_or(ColumnValue::Null);
            if let Some(buf) = self.write_buffer_cols.get_mut(i) {
                buf.push(val);
            }
        }
        self.buffer_row_count += 1;
        self.flush_buffer(); // 每条立即 flush（保证读路径可见性）
    }

    /// 纯时间触发：超过 flush_interval 就 flush（单一变量，自动适配批量大小）
    pub fn maybe_flush(&mut self) {
        if self.last_flush.elapsed() >= self.flush_interval {
            self.flush_buffer();
        }
    }

    /// 强制 flush：列格式 buffer → 直接并行构建 ColumnBlock（零转置）
    pub fn flush_buffer(&mut self) {
        if self.buffer_row_count == 0 {
            self.last_flush = Instant::now();
            return;
        }

        let col_defs: &[ColumnDef] = &self.schema.columns;
        let n = self.buffer_row_count;

        // 取走列格式 buffer（move，零 clone），重置 buffer
        let cols = std::mem::replace(
            &mut self.write_buffer_cols,
            (0..col_defs.len())
                .map(|_| Vec::with_capacity(BLOCK_SIZE))
                .collect(),
        );
        self.buffer_row_count = 0;

        // 并行列构建：每列一个 rayon task，from_slice 直接走二进制边界
        let built: Vec<Vec<ColumnBlock>> = cols
            .into_par_iter()
            .map(|col_values| {
                col_values
                    .chunks(BLOCK_SIZE)
                    .map(|chunk| {
                        let mut block = ColumnBlock::from_slice(chunk);
                        block.compute_zone_map_and_encode();
                        block
                    })
                    .collect::<Vec<_>>()
            })
            .collect();

        // 串行注册
        self.row_count += n;
        for (i, blocks) in built.into_iter().enumerate() {
            let col_name = &col_defs[i].name;
            if let Some(existing) = self.columns.get_mut(col_name) {
                existing.extend(blocks);
            }
        }
        self.last_flush = Instant::now();
    }

    /// 批量插入（并行优化路径）
    ///
    /// 按列并行：每列独立抽取值 + 构建所有 block，完全无中间转置。
    /// 列数即并行度，列越多加速越明显。
    ///
    /// 相比逐行 insert_row 的优势：
    /// - 无逐行块满检查（insert_row 每行检查 is_full）
    /// - 无逐行 finalize（块满自动触发，批量一次性）
    /// - 列间完全并行（rayon fork-join）
    pub fn insert_batch(&mut self, rows: Vec<HashMap<String, ColumnValue>>) {
        if rows.is_empty() {
            return;
        }
        let n = rows.len();
        self.row_count += n;

        let col_defs: &[ColumnDef] = &self.schema.columns;

        // 按列并行：每列独立抽取 + 分块构建（无中间 col_data 转置）
        let built: Vec<Vec<ColumnBlock>> = col_defs
            .into_par_iter()
            .map(|col_def| {
                // 1. 抽取本列所有值
                let values: Vec<ColumnValue> = rows
                    .iter()
                    .map(|row| row.get(&col_def.name).cloned().unwrap_or(ColumnValue::Null))
                    .collect();

                // 2. 按 BLOCK_SIZE 分块并行构建
                values
                    .par_chunks(BLOCK_SIZE)
                    .map(|chunk| {
                        let mut block = ColumnBlock::from_values(chunk.to_vec());
                        block.compute_zone_map_and_encode();
                        block
                    })
                    .collect::<Vec<_>>()
            })
            .collect();

        // 串行注册：按列追加构建好的 blocks
        for (i, blocks) in built.into_iter().enumerate() {
            let col_name = &col_defs[i].name;
            if let Some(existing) = self.columns.get_mut(col_name) {
                existing.extend(blocks);
            }
        }
    }

    /// 批量插入（compact 格式，无 HashMap，最高吞吐路径）
    ///
    /// 每行是按 schema 列序排列的值数组（与 PaxTable::insert_compact_batch 对齐），
    /// 无需 HashMap 查找，直接按列索引转置 + 并行构建。
    ///
    /// 性能：纯构建可达 25M+ rows/s（无 HashMap 开销时）。
    pub fn insert_batch_compact(&mut self, rows: Vec<Vec<ColumnValue>>) {
        if rows.is_empty() {
            return;
        }
        let n = rows.len();
        self.row_count += n;

        let n_cols = self.schema.columns.len();
        let col_defs: &[ColumnDef] = &self.schema.columns;

        // 零 clone 并行转置+构建：按 BLOCK_SIZE 切 chunk，每个 chunk 独立 move 转置+构建
        // 关键：转置和构建在同一 chunk 内完成（局部 cache 友好），多 chunk 并行
        // 相比串行转置（500万 push 单线程），这里每个 chunk 只有 1024×n_cols push 且多 chunk 并行
        let mut rows = rows;
        let mut chunks: Vec<Vec<Vec<ColumnValue>>> = Vec::new();
        while !rows.is_empty() {
            let take = BLOCK_SIZE.min(rows.len());
            let chunk: Vec<_> = rows.drain(..take).collect();
            chunks.push(chunk);
        }

        // 并行：每个 chunk 独立 move 转置（零 clone）+ 构建 ColumnBlock
        // 返回 [chunk][col_block]：每个 chunk 产 n_cols 个 block（按列序）
        let built: Vec<Vec<ColumnBlock>> = chunks
            .into_par_iter()
            .map(|chunk_rows| {
                // 局部 move 转置（1024×n_cols push，cache 友好）
                let mut cols: Vec<Vec<ColumnValue>> = (0..n_cols)
                    .map(|_| Vec::with_capacity(chunk_rows.len()))
                    .collect();
                for row in chunk_rows {
                    for (i, val) in row.into_iter().enumerate() {
                        if i < n_cols {
                            cols[i].push(val); // move，零 clone
                        }
                    }
                }
                // 构建 blocks（每列一个，保序）
                cols.into_iter()
                    .map(|col_values| {
                        let mut block = ColumnBlock::from_slice(&col_values);
                        block.compute_zone_map_and_encode();
                        block
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();

        // 合并：[chunk][col_block] → [col][blocks]（按列重新归类）
        let mut merged: Vec<Vec<ColumnBlock>> = (0..n_cols).map(|_| Vec::new()).collect();
        for chunk_blocks in built {
            for (col_idx, block) in chunk_blocks.into_iter().enumerate() {
                if col_idx < n_cols {
                    merged[col_idx].push(block);
                }
            }
        }

        // 串行注册
        for (i, blocks) in merged.into_iter().enumerate() {
            let col_name = &col_defs[i].name;
            if let Some(existing) = self.columns.get_mut(col_name) {
                existing.extend(blocks);
            }
        }
    }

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
                use super::block::value_distinct_key;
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

#[cfg(test)]
mod columnar_table_tests {
    use super::*;
    use std::collections::HashMap as Map;

    fn schema() -> ColumnarSchema {
        ColumnarSchema {
            table_name: "t".into(),
            columns: vec![
                ColumnDef { name: "id".into(), col_type: ColumnType::I64, nullable: false, dim: None},
                ColumnDef { name: "score".into(), col_type: ColumnType::F64, nullable: true, dim: None},
            ],
        }
    }

    fn row(id: i64, score: f64) -> Map<String, ColumnValue> {
        Map::from([
            ("id".to_string(), ColumnValue::I64(id)),
            ("score".to_string(), ColumnValue::F64(score)),
        ])
    }

    #[test]
    fn insert_row_then_scan_column() {
        let mut t = ColumnarTable::new(schema());
        t.insert_row(row(1, 0.5));
        t.insert_row(row(2, 1.5));
        t.insert_row(row(3, 2.5));

        let ids = t.scan_column("id");
        assert_eq!(ids.len(), 3);
        assert_eq!(ids[0], ColumnValue::I64(1));
        assert_eq!(t.scan_column("nope").len(), 0, "未知列空");
    }

    #[test]
    fn get_row_roundtrip_and_bounds() {
        let mut t = ColumnarTable::new(schema());
        for i in 0..5 {
            t.insert_row(row(i, i as f64));
        }
        let r2 = t.get_row(2).unwrap();
        assert_eq!(r2["id"], ColumnValue::I64(2));
        assert_eq!(r2["score"], ColumnValue::F64(2.0));
        assert!(t.get_row(5).is_none(), "越界 None");
        assert!(t.get_row(999).is_none());
    }

    /// 缺失字段补 Null（schema 对齐语义）
    #[test]
    fn missing_field_becomes_null() {
        let mut t = ColumnarTable::new(schema());
        t.insert_row(Map::from([("id".to_string(), ColumnValue::I64(1))]));
        let r = t.get_row(0).unwrap();
        assert_eq!(r["score"], ColumnValue::Null, "缺省字段按 Null 填充");
    }

    /// insert_batch 批量 + get_row 跨块定位
    #[test]
    fn insert_batch_multi_block_layout() {
        let mut t = ColumnarTable::new(schema());
        let rows: Vec<_> = (0..10).map(|i| row(i, i as f64)).collect();
        t.insert_batch(rows);

        assert_eq!(t.scan_column("id").len(), 10);
        // 跨块定位正确（块行数不均匀时按首列前缀定位）
        assert_eq!(t.get_row(7).unwrap()["id"], ColumnValue::I64(7));
    }

    /// filter_scan 任意谓词返回全局行号
    #[test]
    fn filter_scan_global_row_numbers() {
        let mut t = ColumnarTable::new(schema());
        for i in 0..10 {
            t.insert_row(row(i, if i % 2 == 0 { 1.0 } else { 9.0 }));
        }
        let hits = t.filter_scan("score", |v| v.as_f64() == Some(9.0));
        assert_eq!(hits, vec![1, 3, 5, 7, 9], "奇数行命中");
    }

    /// filter_scan_with_range：闭区间语义
    #[test]
    fn filter_scan_with_range_closed_interval() {
        let mut t = ColumnarTable::new(schema());
        for i in 0..10 {
            t.insert_row(row(i, i as f64));
        }
        let hits = t.filter_scan_with_range("score", &ColumnValue::F64(2.0), &ColumnValue::F64(4.0));
        assert_eq!(hits, vec![2, 3, 4], "含两端");
    }

    /// multi_column_filter 交集语义
    #[test]
    fn multi_column_filter_intersection() {
        let mut t = ColumnarTable::new(schema());
        for i in 0..10 {
            t.insert_row(row(i, i as f64));
        }
        let filters: Vec<ColumnFilter> = vec![
            (
                "id".to_string(),
                Box::new(|v: &ColumnValue| v.as_i64().is_some_and(|n| n >= 3)),
            ),
            (
                "score".to_string(),
                Box::new(|v: &ColumnValue| v.as_f64().is_some_and(|f| f < 6.0)),
            ),
        ];
        let hits = t.multi_column_filter(&filters);
        assert_eq!(hits, vec![3, 4, 5], "id>=3 AND score<6");
    }

    /// get_column 返回块列表访问器
    #[test]
    fn get_column_block_accessor() {
        let mut t = ColumnarTable::new(schema());
        t.insert_row(row(1, 1.0));
        let blocks = t.get_column("id").unwrap();
        assert!(!blocks.is_empty());
        assert!(t.get_column("nope").is_none());
    }
}
