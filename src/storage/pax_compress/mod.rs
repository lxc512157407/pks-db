/// 列级 LZ4 压缩
///
/// 设计思想：
///   - 列存天然适合压缩（同类型数据连续存储）
///   - LZ4 解压速度 4GB/s+（StarRocks/DuckDB 默认选择）
///   - 压缩比: 通常 2-5x（整数列更高，BitPacked 可达 10x+）
///   - 自适应策略：只压缩收益明显的列（阈值可配）
///
/// 三层压缩策略：
///   Layer 1: 轻量编码（RLE/Dictionary/BitPacked）— 已有 auto_encode()
///   Layer 2: LZ4 字节压缩 — 本文件实现
///   Layer 3: (未来) zstd 高压缩比 — 冷数据

mod codec;
mod compress;
mod types;
#[cfg(test)]
mod tests;

pub use types::{CompressedColumn, CompressConfig, CompressStats};
pub use compress::{compress_column, decompress_column, compress_columns};
pub use codec::{serialize_column, deserialize_column};
