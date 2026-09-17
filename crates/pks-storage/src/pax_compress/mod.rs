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
/// Per-column 自适应编码（RLE / Delta / Bit-Packing / Dictionary）
pub mod encoding;
mod types;
pub use codec::{deserialize_column, serialize_column};
pub use compress::{
    compress_column, compress_columns, decompress_column, decompress_column_with_config,
};
pub use encoding::{ColumnEncoding, choose_encoding, decode_column, encode_column};
pub use types::{CompressConfig, CompressStats, CompressedColumn, MAX_DECOMPRESS_SIZE};

/// 序列化 &[ColumnValue] 为字节流（供 encoding.rs 的 Raw 路径使用）
///
/// 与 `serialize_column` 逻辑一致，但接收 `&[ColumnValue]` 而非 `&ColumnBlock`。
pub fn serialize_column_values(values: &[crate::columnar_store::ColumnValue]) -> Vec<u8> {
    use crate::columnar_store::ColumnBlock;
    // 构造临时 ColumnBlock（零拷贝语义：ColumnBlock 内部就是 Vec<ColumnValue>）
    let block = ColumnBlock::from_values(values.to_vec());
    serialize_column(&block)
}
#[cfg(test)]
mod tests;
#[cfg(test)]
mod codec_roundtrip_tests;
#[cfg(test)]
mod codec_proptests;
#[cfg(test)]
mod compress_deep_tests;
