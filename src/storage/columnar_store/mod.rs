/// 列存存储引擎 — 基于 SIGMOD'26 L3 思想适配
///
/// L3: A GPU-Native Co-Designed Data Format for Learned Lossless
/// Lightweight Compression (SIGMOD'26, 清华/人大)
///
/// 核心思想适配到嵌入式 CPU 场景：
///   - 列式存储：每列独立存储，支持只扫描需要的列
///   - 轻量压缩：Bit-Packing / RLE / Dictionary Encoding
///   - 向量化扫描：批量处理 SIMD 友好的数据块
///   - Zone Map：列级 min/max 统计加速过滤
///   - Null Bitmap：高效空值处理
///
/// 数据布局：
///   ColumnBlock: 固定行数的列数据块（如 1024 行）
///   每个块包含: null_bitmap + data_buffer + zone_map + encoding

pub mod types;
pub mod zone_map;
pub mod block;
pub mod table;
pub mod manager;

#[cfg(test)]
mod tests;

// 重新导出所有公共接口，保持对外接口不变
pub use types::{ColumnValue, ColumnType, Encoding, Aggregation, compare_values, values_equal};
pub use zone_map::ZoneMap;
pub use block::{ColumnBlock, BLOCK_SIZE};
pub use table::{ColumnarSchema, ColumnDef, ColumnarTable, BlockStats};
pub use manager::ColumnarManager;
