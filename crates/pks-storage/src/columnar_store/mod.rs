//! 列存存储引擎 — 基于 SIGMOD'26 L3 思想适配
//!
//! L3: A GPU-Native Co-Designed Data Format for Learned Lossless
//! Lightweight Compression (SIGMOD'26, 清华/人大)
//!
//! 核心思想适配到嵌入式 CPU 场景：
//!   - 列式存储：每列独立存储，支持只扫描需要的列
//!   - 轻量压缩：Bit-Packing / RLE / Dictionary Encoding
//!   - 向量化扫描：批量处理 SIMD 友好的数据块
//!   - Zone Map：列级 min/max 统计加速过滤
//!   - Null Bitmap：高效空值处理
//!
//! 数据布局：
//!   ColumnBlock: 固定行数的列数据块（如 1024 行）
//!   每个块包含: null_bitmap + data_buffer + zone_map + encoding

pub mod block;
pub mod manager;
pub mod table;
pub mod types;
pub mod zero_copy;
pub mod zone_map;

// 重新导出所有公共接口，保持对外接口不变
pub use block::{BLOCK_SIZE, ColumnBlock};
pub use manager::ColumnarManager;
pub use table::{BlockStats, ColumnDef, ColumnarSchema, ColumnarTable};
pub use types::{Aggregation, ColumnType, ColumnValue, Encoding, compare_values, values_equal};
pub use zone_map::ZoneMap;
#[cfg(test)]
mod manager_table_tests;
#[cfg(test)]
mod zero_copy_tests;
#[cfg(test)]
mod block_tests;
#[cfg(test)]
mod tests;
