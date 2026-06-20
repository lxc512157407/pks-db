//! ZoneMap 索引结构
//!
//! 提供数据块级别的过滤能力，通过维护每块的 min/max 统计信息，
//! 在扫描时跳过不可能包含目标数据的块，减少 I/O。
//!
//! 设计参考：Apache Parquet 的 ZoneMap 索引概念。
//! 支持两级索引：Level-1 全局 min/max + Level-2 每 16 块的分组索引。

use super::encoding::{compare_encoded, encode_i64_ordered};
use std::cmp::Ordering;

/// 数据块索引
///
/// 记录单个数据块的统计信息，用于 ZoneMap 过滤。
#[derive(Debug, Clone)]
pub struct BlockIndex {
    /// 块内最小键值（有序编码后）
    pub min_key: i64,
    /// 块内最大键值（有序编码后）
    pub max_key: i64,
    /// 各列的最小值（二进制编码，8 字节定长）
    pub min_values: Vec<[u8; 8]>,
    /// 各列的最大值（二进制编码，8 字节定长）
    pub max_values: Vec<[u8; 8]>,
    /// 块在文件中的偏移量
    pub offset: u64,
    /// 块的字节长度
    pub length: u32,
    /// 块内的行数
    pub row_count: u32,
}

impl BlockIndex {
    /// 检查块是否为空
    pub fn is_empty(&self) -> bool {
        self.row_count == 0
    }

    /// 获取需要扫描的块索引列表
    ///
    /// 根据过滤条件和比较操作符，判断该块是否可能包含匹配数据。
    /// op 值：0=EQ, 2=GT, 3=GTE, 4=LT, 5=LTE
    pub fn get_blocks_to_scan(&self, filter_bytes: &[u8], op: u8) -> Vec<usize> {
        let min_key_bytes = encode_i64_ordered(self.min_key).to_le_bytes();
        let max_key_bytes = encode_i64_ordered(self.max_key).to_le_bytes();

        let min_cmp = compare_encoded(filter_bytes, &min_key_bytes);
        let max_cmp = compare_encoded(filter_bytes, &max_key_bytes);

        match op {
            // GT：过滤值 >= max_key 则跳过
            2 => {
                if let Some(Ordering::Less) = max_cmp {
                    Vec::new()
                } else {
                    vec![0]
                }
            }
            // GTE：过滤值 > max_key 则跳过
            3 => {
                if let Some(Ordering::Less) = min_cmp {
                    Vec::new()
                } else {
                    vec![0]
                }
            }
            // LT：过滤值 <= min_key 则跳过
            4 => {
                if let Some(Ordering::Greater) = min_cmp {
                    Vec::new()
                } else {
                    vec![0]
                }
            }
            // LTE：过滤值 < min_key 则跳过
            5 => {
                if let Some(Ordering::Greater) = max_cmp {
                    Vec::new()
                } else {
                    vec![0]
                }
            }
            _ => vec![0],
        }
    }
}

/// Bitcask 块级键范围索引（原 ZoneMap，重命名以消除与列级 ZoneMap 同名混淆）
///
/// 维护所有数据块的统计信息，支持两级索引加速过滤。
/// 注意：此结构与 `crate::storage::zone_map::ZoneMap`（列级 min/max 统计）语义不同。
#[derive(Debug, Clone)]
pub struct BlockKeyRangeIndex {
    blocks: Vec<BlockIndex>,
    level_1_min: Vec<u8>,
    level_1_max: Vec<u8>,
    level_2_blocks: Vec<(u64, u64, Vec<u8>, Vec<u8>)>,
}

impl Default for BlockKeyRangeIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockKeyRangeIndex {
    pub fn new() -> Self {
        BlockKeyRangeIndex {
            blocks: Vec::new(),
            level_1_min: Vec::new(),
            level_1_max: Vec::new(),
            level_2_blocks: Vec::new(),
        }
    }

    /// 添加一个数据块到索引
    pub fn add_block(&mut self, block: BlockIndex) {
        if self.blocks.is_empty() {
            self.level_1_min = encode_i64_ordered(block.min_key).to_le_bytes().to_vec();
            self.level_1_max = encode_i64_ordered(block.max_key).to_le_bytes().to_vec();
        } else {
            let new_min = encode_i64_ordered(block.min_key).to_le_bytes();
            let new_max = encode_i64_ordered(block.max_key).to_le_bytes();
            if compare_encoded(&new_min, &self.level_1_min) == Some(Ordering::Less) {
                self.level_1_min = new_min.to_vec();
            }
            if compare_encoded(&new_max, &self.level_1_max) == Some(Ordering::Greater) {
                self.level_1_max = new_max.to_vec();
            }
        }
        self.blocks.push(block);

        // 每 16 个块创建一个 Level-2 分组
        if self.blocks.len().is_multiple_of(16) {
            let start = (self.blocks.len() - 16) as u64;
            let end = self.blocks.len() as u64;
            let mut min_val = self.blocks[start as usize].min_key;
            let mut max_val = self.blocks[start as usize].max_key;
            for i in start..end {
                min_val = min_val.min(self.blocks[i as usize].min_key);
                max_val = max_val.max(self.blocks[i as usize].max_key);
            }
            self.level_2_blocks.push((
                start,
                end,
                encode_i64_ordered(min_val).to_le_bytes().to_vec(),
                encode_i64_ordered(max_val).to_le_bytes().to_vec(),
            ));
        }
    }

    /// 获取候选块索引列表
    ///
    /// 根据过滤条件和操作符，利用两级索引跳过不可能包含匹配数据的块。
    pub fn get_candidate_blocks(&self, filter_bytes: &[u8], op: u8) -> Vec<usize> {
        if self.blocks.is_empty() {
            return Vec::new();
        }

        // Level-1 过滤：检查全局 min/max
        match op {
            2 | 3
                if compare_encoded(filter_bytes, &self.level_1_max) == Some(Ordering::Greater) =>
            {
                return Vec::new();
            }
            4 | 5 if compare_encoded(filter_bytes, &self.level_1_min) == Some(Ordering::Less) => {
                return Vec::new();
            }
            _ => {}
        }

        let mut candidates = Vec::new();

        // Level-2 分组过滤（如果存在）
        if !self.level_2_blocks.is_empty() {
            for (start, end, min_val, max_val) in &self.level_2_blocks {
                let include = match op {
                    2 | 3 => compare_encoded(filter_bytes, max_val) != Some(Ordering::Greater),
                    4 | 5 => compare_encoded(filter_bytes, min_val) != Some(Ordering::Less),
                    _ => true,
                };
                if include {
                    for i in *start..*end {
                        candidates.push(i as usize);
                    }
                }
            }
        } else {
            // 逐块过滤
            for (i, block) in self.blocks.iter().enumerate() {
                let min_key_bytes = encode_i64_ordered(block.min_key).to_le_bytes();
                let max_key_bytes = encode_i64_ordered(block.max_key).to_le_bytes();
                let include = match op {
                    2 => compare_encoded(filter_bytes, &max_key_bytes) != Some(Ordering::Greater),
                    3 => compare_encoded(filter_bytes, &min_key_bytes) != Some(Ordering::Less),
                    4 => compare_encoded(filter_bytes, &min_key_bytes) != Some(Ordering::Less),
                    5 => compare_encoded(filter_bytes, &max_key_bytes) != Some(Ordering::Greater),
                    _ => true,
                };
                if include {
                    candidates.push(i);
                }
            }
        }

        candidates
    }

    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// A65: 获取指定块索引的文件偏移量
    pub fn block_offset(&self, idx: usize) -> Option<u64> {
        self.blocks.get(idx).map(|b| b.offset)
    }

    /// A65: 获取候选块对应的文件偏移量列表
    ///
    /// 与 get_candidate_blocks 配合使用：先用后者拿到候选块索引，
    /// 再用本方法转为 offset 集合供扫描路径过滤。
    pub fn candidate_offsets(&self, filter_bytes: &[u8], op: u8) -> Vec<u64> {
        self.get_candidate_blocks(filter_bytes, op)
            .into_iter()
            .filter_map(|idx| self.block_offset(idx))
            .collect()
    }
}
