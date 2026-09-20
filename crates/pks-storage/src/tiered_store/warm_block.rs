/// Warm 层存储单元 — LZ4 压缩的列数据
///
/// Warm 层是三层内存分层存储的中间层：
///   - 接收从 Hot 层降级的数据，使用 LZ4 压缩减少内存占用
///   - 被访问时解压晋升回 Hot 层
///   - 超出预算时淘汰到 Cold 层（磁盘）
use crate::columnar_store::{ColumnBlock, ColumnValue};
use crate::pax_compress::{self, CompressConfig, CompressedColumn};
use std::io;

// ========================================================================
// 块的估算大小
// ========================================================================

/// 估算一个 ColumnBlock 的内存占用（字节）
pub(crate) fn estimate_column_size(col: &ColumnBlock) -> usize {
    let mut size = 0;
    for i in 0..col.row_count {
        if let Some(cv) = col.get(i) {
            size += match cv {
                ColumnValue::Null => 1,
                ColumnValue::I64(_) => 9, // tag + 8 bytes
                ColumnValue::F64(_) => 9,
                ColumnValue::Bool(_) => 2,
                ColumnValue::Str(s) => 3 + s.len(), // tag + len + data
                ColumnValue::Uuid(_) | ColumnValue::IPv6(_) => 17,
                ColumnValue::IPv4(_) => 5,
                ColumnValue::MacAddr(_) => 9,
                ColumnValue::Point(..) => 17,
                ColumnValue::Rect(..) => 33,
                // batch-3：向量（tag+len+元素×4B；下界按 8 维估）
                ColumnValue::Vector(v) => 5 + v.len() * 4,
                // batch-4：嵌套粗估（子值均值 12B）
                ColumnValue::List(v) => 5 + v.len() * 12,
                ColumnValue::Struct(v) => 5 + v.len() * 20,
                ColumnValue::Decimal128(_, _) => 17,
                ColumnValue::I4(_) => 2,
                ColumnValue::I8(_) | ColumnValue::U8(_) => 2,
                ColumnValue::I16(_) | ColumnValue::U16(_) => 3,
                ColumnValue::I32(_) | ColumnValue::U32(_) | ColumnValue::Date(_) => 5,
                ColumnValue::U64(_) => 9,
                ColumnValue::F32(_) => 5,
                ColumnValue::Time(_) | ColumnValue::Timestamp(_) => 9,
                ColumnValue::Xml(s) => 3 + s.len(),
                ColumnValue::Bytes(b) | ColumnValue::Json(b) | ColumnValue::Wkb(b) => 5 + b.len(),
            };
        }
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
#[derive(Clone, serde::Serialize, serde::Deserialize)]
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
    /// 最后访问时间（不参与序列化）
    #[serde(skip)]
    pub last_access: Option<std::time::Instant>,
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
                // 压缩比不够，保留原始数据（从 TypedColumn 解包为 Vec<ColumnValue>）
                let raw: Vec<ColumnValue> = (0..col.row_count).filter_map(|i| col.get(i)).collect();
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
            last_access: Some(std::time::Instant::now()),
        }
    }

    /// 解压回 ColumnBlock 列表
    ///
    /// 一致性校验：空列兜底（`ColumnBlock::new()`，row_count=0）曾是静默丢行
    /// 的温床——块 row_count=1024 而某列 0 行，扫描时 deleted 位图越界或整块
    /// 判死。现在列缺失/行数不符直接报错，让上层 force 回提失败显式暴露。
    pub fn decompress(&self) -> io::Result<Vec<ColumnBlock>> {
        let mut columns = Vec::with_capacity(self.compressed_columns.len());
        for i in 0..self.compressed_columns.len() {
            let col = if let Some(ref cc) = self.compressed_columns[i] {
                Self::decompress_column(cc, self.row_count)?
            } else if let Some(ref raw) = self.raw_columns[i] {
                Self::column_from_raw(raw, self.row_count)
            } else {
                return Err(io::Error::other(format!(
                    "warm block col {i}: neither compressed nor raw data present (block corrupted)"
                )));
            };
            if col.row_count != self.row_count {
                return Err(io::Error::other(format!(
                    "warm block col {i}: row_count inconsistent (column {} vs block {})",
                    col.row_count, self.row_count
                )));
            }
            columns.push(col);
        }
        Ok(columns)
    }

    /// 解压单个压缩列
    fn decompress_column(cc: &CompressedColumn, row_count: usize) -> io::Result<ColumnBlock> {
        let data = pax_compress::decompress_column(cc)?;
        let mut col = ColumnBlock::from_values(data);
        col.row_count = row_count;
        // 重建 zone_map
        col.compute_zone_map();
        Ok(col)
    }

    /// 从原始数据构建 ColumnBlock
    fn column_from_raw(raw: &[ColumnValue], row_count: usize) -> ColumnBlock {
        let mut col = ColumnBlock::from_values(raw.to_vec());
        col.row_count = row_count;
        col.compute_zone_map();
        col
    }

    /// 实际占用内存
    pub fn memory_usage(&self) -> usize {
        self.compressed_size + self.keys.len() * 8 + self.deleted.len()
    }
}
