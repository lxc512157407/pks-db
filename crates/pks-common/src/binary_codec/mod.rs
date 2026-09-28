//! 二进制编解码模块
//!
//! 提供列式存储的二进制序列化/反序列化能力，包括：
//! - 有序编码（保持排序语义的编码方案）
//! - SIMD 加速的批量解码
//! - ZoneMap 索引结构
//! - CompactValue 的二进制编解码
//! - `pks_codec`：操作层结构化序列化适配层（铁律 14）
//!
//! 设计决策：使用 tag 字节区分值类型，确保编码后可按字节序直接比较排序。
//!
//! 注意：`bincode_decode` 模块已删除（铁律 10：死代码，外部无调用者）。

pub mod batch_decode;
pub mod decoding;
pub mod encoding;
// 差距 #11：核心值编解码字节快照回归（insta diff 审核替代手维护断言）
#[cfg(test)]
mod snapshot_tests;
/// Plan34 批 C：pks_codec 下沉 pks-common（操作层序列化适配层，无 storage 类型依赖）。
/// 此处 re-export 保持 `crate::storage::binary_codec::pks_codec` 路径零改动。
pub use crate::pks_codec;
pub mod simd;

/// 二进制格式版本号
pub const FORMAT_V2: u8 = 0x02;
/// P2: schema 驱动无 tag 格式——有 schema 时省掉每 value 的 1B tag
/// payload: [bitmap 8B][raw values in schema order, no tag bytes]
/// I64: 8B XOR encoded | F64: 8B XOR encoded | Bool: 1B | String: 4B len + bytes
pub const FORMAT_V3: u8 = 0x03;

// 重新导出所有公共接口，保持与原始单文件模块的兼容性
pub use batch_decode::{decode_batch_f64, decode_batch_i64};
pub use decoding::{decode_value_from_bytes, skip_value};
pub use encoding::{
    compare_encoded, encode_i64_ordered, encode_value_to_bytes, eval_filter_binary,
};
// 操作层编解码适配层统一入口（saga 日志 / config 层级 / schema 元数据）
pub use pks_codec::{deserialize, deserialize_from_cursor, serialize};
