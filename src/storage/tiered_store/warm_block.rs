/// Warm 层存储单元 — LZ4 压缩的列数据
///
/// Warm 层是三层内存分层存储的中间层：
///   - 接收从 Hot 层降级的数据，使用 LZ4 压缩减少内存占用
///   - 被访问时解压晋升回 Hot 层
///   - 超出预算时淘汰到 Cold 层（磁盘）
use crate::storage::columnar_store::{ColumnBlock, ColumnValue};
use crate::storage::pax_compress::{self, CompressConfig, CompressedColumn};
use std::io;
use std::time::Instant;

// ========================================================================
// 块的估算大小
// ========================================================================

/// 估算一个 ColumnBlock 的内存占用（字节）
pub(crate) fn estimate_column_size(col: &ColumnBlock) -> usize {
    let mut size = 0;
    for cv in &col.data {
        size += match cv {
            ColumnValue::Null => 1,
            ColumnValue::Int64(_) => 9,   // tag + 8 bytes
            ColumnValue::Float64(_) => 9,
            ColumnValue::Bool(_) => 2,
            ColumnValue::String(s) => 3 + s.len(), // tag + len + data
        };
    }
    size += col.null_bitmap.len(); // 1 byte per row
    size += 64; // zone_map + overhead
    size
}

/// 估算一组列的总内存占用
pub fn estimate_blocks_size(columns: &[ColumnBlock]) -> usize {
    columns.iter().map(estimate_column_size).sum()
}

// ========================================================================
// Warm 块
// ========================================================================

/// Warm 层存储单元：每列一个 LZ4 压缩包
#[derive(Clone)]
pub struct WarmBlock {
    /// 块索引（在 PaxTable.blocks 中的位置）
    pub block_idx: usize,
    /// 每列的压缩数据
    pub compressed_columns: Vec<Option<CompressedColumn>>,
    /// 未压缩列的原始数据（压缩比不够的列保留原始数据）
    pub raw_columns: Vec<Option<Vec<ColumnValue>>>,
    /// 主键（保留在内存，用于索引查找）
    pub keys: Vec<i64>,
    /// 删除标记
    pub deleted: Vec<bool>,
    /// 行数
    pub row_count: usize,
    /// 原始大小（字节）
    pub original_size: usize,
    /// 压缩后大小（字节）
    pub compressed_size: usize,
    /// 最后访问时间
    pub last_access: Instant,
}

impl WarmBlock {
    /// 从列数据创建 Warm 块
    pub fn from_columns(
        block_idx: usize,
        keys: Vec<i64>,
        deleted: Vec<bool>,
        row_count: usize,
        columns: &[ColumnBlock],
        config: &CompressConfig,
    ) -> Self {
        let mut compressed_columns = Vec::with_capacity(columns.len());
        let mut raw_columns = Vec::with_capacity(columns.len());
        let mut original_size = 0usize;
        let mut compressed_size = 0usize;

        for col in columns {
            original_size += estimate_column_size(col);
            if let Some(cc) = pax_compress::compress_column(col, config) {
                compressed_size += cc.compressed_size;
                compressed_columns.push(Some(cc));
                raw_columns.push(None);
            } else {
                // 压缩比不够，保留原始数据
                let raw: Vec<ColumnValue> = col.data.clone();
                compressed_size += raw.len() * 12; // 粗估
                compressed_columns.push(None);
                raw_columns.push(Some(raw));
            }
        }

        WarmBlock {
            block_idx,
            compressed_columns,
            raw_columns,
            keys,
            deleted,
            row_count,
            original_size,
            compressed_size,
            last_access: Instant::now(),
        }
    }

    /// 解压回 ColumnBlock 列表
    pub fn decompress(&self) -> io::Result<Vec<ColumnBlock>> {
        let mut columns = Vec::with_capacity(self.compressed_columns.len());
        for i in 0..self.compressed_columns.len() {
            if let Some(ref cc) = self.compressed_columns[i] {
                columns.push(Self::decompress_column(cc, self.row_count)?);
            } else if let Some(ref raw) = self.raw_columns[i] {
                columns.push(Self::column_from_raw(raw, self.row_count));
            } else {
                columns.push(ColumnBlock::new());
            }
        }
        Ok(columns)
    }

    /// 解压单个压缩列
    fn decompress_column(
        cc: &CompressedColumn,
        row_count: usize,
    ) -> io::Result<ColumnBlock> {
        let data = pax_compress::decompress_column(cc)?;
        let mut col = ColumnBlock::new();
        col.data = data;
        col.row_count = row_count;
        col.null_bitmap = col.data.iter().map(|v: &ColumnValue| v.is_null()).collect();
        // 重建 zone_map
        col.zone_map = Some(crate::storage::pax_backend::compute_zone_map(&col.data));
        Ok(col)
    }

    /// 从原始数据构建 ColumnBlock
    fn column_from_raw(raw: &[ColumnValue], row_count: usize) -> ColumnBlock {
        let mut col = ColumnBlock::new();
        col.data = raw.to_vec();
        col.row_count = row_count;
        col.null_bitmap = col.data.iter().map(|v: &ColumnValue| v.is_null()).collect();
        col.zone_map = Some(crate::storage::pax_backend::compute_zone_map(&col.data));
        col
    }

    /// 实际占用内存
    pub fn memory_usage(&self) -> usize {
        self.compressed_size + self.keys.len() * 8 + self.deleted.len()
    }
}
