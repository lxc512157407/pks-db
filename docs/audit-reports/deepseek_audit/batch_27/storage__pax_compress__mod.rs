//! 列级压缩
//!
//! 设计思想：
//!   - 列存天然适合压缩（同类型数据连续存储）
//!   - 压缩级别可配置，兼顾 CPU 受限与高压缩比场景
//!   - 压缩比: 通常 2-5x（整数列更高，BitPacked 可达 10x+）
//!   - 自适应策略：只压缩收益明显的列（阈值可配）
//!
//! 三层压缩策略：
//!   Layer 1: 轻量编码（RLE/Dictionary/BitPacked）— 已有 auto_encode()
//!   Layer 2: 字节压缩 — 本文件实现
//!   Layer 3: (未来) 冷数据压缩策略

mod codec;
mod compress;
mod types;
pub use codec::{deserialize_column, serialize_column};
pub use compress::{
    compress_column, compress_columns, decompress_column, decompress_column_with_config,
};
pub use types::{CompressConfig, CompressStats, CompressedColumn, MAX_DECOMPRESS_SIZE};
