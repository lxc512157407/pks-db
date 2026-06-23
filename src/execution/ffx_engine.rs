//! FFX — 向量化执行引擎 (Fast Filter eXecute)
//!
//! 核心设计：写时行追加（OLTP），读时列式批量处理（OLAP）
//!
//! 传统执行模型（Volcano/Iterator）：
//!   for each row:
//!     evaluate predicate(row)  ← 逐行，函数调用开销大，cache 不友好
//!
//! FFX 向量化执行模型：
//!   for each column:
//!     batch_evaluate(column, &mut bitmap)  ← 批量，SIMD 友好，cache 友好
//!   materialize(bitmap)  ← 只组装匹配行
//!
//! 论文支撑：
//!   - SIGMOD 2026 FFX — 列式向量化执行
//!   - DuckDB vectorized execution
//!   - MonetDB vectorized processing
//!
//! 实现成熟度: [Partial]

use crate::storage::columnar_store::ColumnValue;

/// 过滤谓词
#[derive(Debug, Clone)]
pub enum Predicate {
    /// 等值匹配 field == value
    Eq(String, ColumnValue),
    /// 不等 field != value
    Neq(String, ColumnValue),
    /// 大于 field > value
    Gt(String, ColumnValue),
    /// 大于等于 field >= value
    Gte(String, ColumnValue),
    /// 小于 field < value
    Lt(String, ColumnValue),
    /// 小于等于 field <= value
    Lte(String, ColumnValue),
    /// AND 组合
    And(Vec<Predicate>),
    /// OR 组合
    Or(Vec<Predicate>),
    /// IS NULL
    IsNull(String),
    /// IS NOT NULL
    IsNotNull(String),
}

/// 位图：标记哪些行匹配
#[derive(Debug, Clone)]
pub struct Bitmap {
    words: Vec<u64>,
    len: usize,
    count: usize,
}

impl Bitmap {
    const WORD_BITS: usize = u64::BITS as usize;

    pub fn new(len: usize) -> Self {
        let mut bitmap = Bitmap {
            words: vec![u64::MAX; Self::word_len(len)],
            len,
            count: len,
        };
        bitmap.mask_tail();
        bitmap
    }

    pub fn new_false(len: usize) -> Self {
        Bitmap {
            words: vec![0; Self::word_len(len)],
            len,
            count: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn is_set(&self, idx: usize) -> bool {
        self.get(idx)
    }

    pub fn get(&self, idx: usize) -> bool {
        let word_idx = idx / Self::WORD_BITS;
        let bit_idx = idx % Self::WORD_BITS;
        (self.words[word_idx] & (1u64 << bit_idx)) != 0
    }

    /// 设置指定位
    pub fn set(&mut self, idx: usize, val: bool) {
        let word_idx = idx / Self::WORD_BITS;
        let bit_idx = idx % Self::WORD_BITS;
        let mask = 1u64 << bit_idx;
        let old = (self.words[word_idx] & mask) != 0;
        if val {
            self.words[word_idx] |= mask;
        } else {
            self.words[word_idx] &= !mask;
        }
        if val && !old {
            self.count += 1;
        } else if !val && old {
            self.count -= 1;
        }
    }

    /// AND 操作：与另一个 bitmap 取交集（缺失行按 false 处理）
    pub fn and(&mut self, other: &Bitmap) {
        let min_len = self.len.min(other.len);
        self.resize_to_len(self.len.max(other.len));

        let full_words = min_len / Self::WORD_BITS;
        for i in 0..full_words {
            self.words[i] &= other.words[i];
        }

        if min_len < self.len {
            self.clear_range(min_len, self.len);
        }
        if min_len % Self::WORD_BITS != 0 {
            self.apply_tail_and(other, min_len);
        }

        self.mask_tail();
        self.count = self.count_ones();
    }

    /// OR 操作：与另一个 bitmap 取并集（结果覆盖双侧全集）
    pub fn or(&mut self, other: &Bitmap) {
        self.resize_to_len(self.len.max(other.len));

        let full_words = other.len / Self::WORD_BITS;
        for i in 0..full_words {
            self.words[i] |= other.words[i];
        }
        if other.len % Self::WORD_BITS != 0 {
            let tail_mask = Self::tail_mask(other.len % Self::WORD_BITS);
            self.words[full_words] |= other.words[full_words] & tail_mask;
        }

        self.mask_tail();
        self.count = self.count_ones();
    }

    fn apply_tail_and(&mut self, other: &Bitmap, min_len: usize) {
        let word_idx = min_len / Self::WORD_BITS;
        let tail_mask = Self::tail_mask(min_len % Self::WORD_BITS);
        self.words[word_idx] = (self.words[word_idx] & !tail_mask)
            | ((self.words[word_idx] & other.words[word_idx]) & tail_mask);
    }

    fn resize_to_len(&mut self, len: usize) {
        if len <= self.len {
            return;
        }
        self.words.resize(Self::word_len(len), 0);
        self.len = len;
    }

    fn clear_range(&mut self, start: usize, end: usize) {
        for idx in start..end {
            let word_idx = idx / Self::WORD_BITS;
            let bit_idx = idx % Self::WORD_BITS;
            self.words[word_idx] &= !(1u64 << bit_idx);
        }
    }

    pub fn count_ones(&self) -> usize {
        let last_idx = match self.words.len().checked_sub(1) {
            Some(idx) => idx,
            None => return 0,
        };
        self.words
            .iter()
            .enumerate()
            .map(|(idx, word)| {
                let word = if idx == last_idx {
                    *word & Self::tail_mask(self.len % Self::WORD_BITS)
                } else {
                    *word
                };
                word.count_ones() as usize
            })
            .sum()
    }

    fn word_len(len: usize) -> usize {
        len / Self::WORD_BITS + usize::from(len % Self::WORD_BITS != 0)
    }

    fn tail_mask(bits: usize) -> u64 {
        if bits == 0 {
            u64::MAX
        } else {
            (1u64 << bits) - 1
        }
    }

    fn mask_tail(&mut self) {
        if let Some(last) = self.words.last_mut() {
            *last &= Self::tail_mask(self.len % Self::WORD_BITS);
        }
    }

    /// 从匹配行构建结果集
    pub fn materialize_rows(
        &self,
        rows: Vec<crate::storage::pks_backend::Row>,
    ) -> Vec<crate::storage::pks_backend::Row> {
        rows.into_iter()
            .enumerate()
            .filter(|(idx, _)| self.is_set(*idx))
            .map(|(_, row)| row)
            .collect()
    }

    /// 从匹配行构建结果集（HashMap<String, Value> 版本，JOIN 路径使用）
    pub fn materialize_hashmap_rows(
        &self,
        rows: &[std::collections::HashMap<String, serde_json::Value>],
    ) -> Vec<std::collections::HashMap<String, serde_json::Value>> {
        rows.iter()
            .enumerate()
            .filter(|(idx, _)| self.is_set(*idx))
            .map(|(_, row)| row.clone())
            .collect()
    }
}

/// 批量评估谓词：对行列表应用过滤条件，返回匹配位图
///
/// 实现 FFX 向量化执行模型的核心方法：
/// - 遍历所有行，逐行检查谓词条件
/// - 返回位图标记哪些行匹配
/// - 未来可优化为列式批量处理（SIMD 友好）
pub fn batch_evaluate(
    rows: &[crate::storage::pks_backend::Row],
    filters: &std::collections::HashMap<String, serde_json::Value>,
) -> Bitmap {
    let mut bitmap = Bitmap::new_false(rows.len());
    for (idx, row) in rows.iter().enumerate() {
        let matched = filters.iter().all(|(field, expected)| {
            // 已知限制：复杂过滤器（Object 类型，如 {"$gt": 5}）在此处被跳过（视为匹配）。
            // 简单等值过滤器的完整语义请走 filter.rs 的 parse_filter 路径。
            if expected.is_object() {
                return true;
            }
            // A-82-5 修复：字段不存在时按 SQL 语义返回 false（WHERE age=5 对 age IS NULL 不匹配）。
            // 原先 unwrap_or(true) 会导致缺失字段被误判为匹配，返回错误结果集。
            row.get(field.as_str())
                .map(|v| v.to_json_value() == *expected)
                .unwrap_or(false)
        });
        bitmap.set(idx, matched);
    }
    bitmap
}

/// 批量评估谓词（HashMap<String, Value> 版本）：对行列表应用过滤条件，返回匹配位图
///
/// 用于 JOIN 路径中对 HashMap<String, Value> 格式的行进行向量化过滤
pub fn batch_evaluate_hashmap(
    rows: &[std::collections::HashMap<String, serde_json::Value>],
    filters: &std::collections::HashMap<String, serde_json::Value>,
) -> Bitmap {
    let mut bitmap = Bitmap::new_false(rows.len());
    for (idx, row) in rows.iter().enumerate() {
        let matched = filters.iter().all(|(field, expected)| {
            // 已知限制：复杂过滤器（Object 类型）在此处被跳过（视为匹配）。
            if expected.is_object() {
                return true;
            }
            // A-82-5 修复：字段不存在时按 SQL 语义返回 false。
            row.get(field.as_str())
                .map(|v| *v == *expected)
                .unwrap_or(false)
        });
        bitmap.set(idx, matched);
    }
    bitmap
}
