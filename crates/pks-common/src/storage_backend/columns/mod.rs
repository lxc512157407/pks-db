use super::nullmask::NullMask;
use super::varlen::VarLenBuffer;
use crate::value::{CompactValue, Row, SmallStr};
/// 列块的单列载体——同构 typed 向量，消除逐值 `CompactValue` 枚举分派。
///
/// 由 PAX 块的 `TypedColumn` 一次性归一化得到（每列一次 match），整数/浮点/布尔
/// 列为纯 typed Vec，字符串列为"单字节缓冲 + offsets"（零逐值堆分配）。
/// 罕见 backing（Json/Uuid/Point/…）走 `Compact` 回退，行为与旧逐值路径完全一致。
///
/// `nulls[i] == true` 表示第 i 行为 NULL（此时 typed values[i] 无意义，置默认值）；
/// `Compact` 变体直接以 `CompactValue::Null` 表示空值。
// ===== 模块拆分（2026-09-26，自原 810 行单文件按类型拆出）=====
// ChunkColumn 枚举 + impl（列值访问/zone_map/序列化视图）
mod chunk_column;
// ColumnarChunk（keys + 列）
mod columnar_chunk;
// 密封区元数据与范围提示类型
mod range_hints;

pub use chunk_column::*;
pub use columnar_chunk::*;
pub use range_hints::*;

#[cfg(test)]
mod chunk_column_tests;
#[cfg(test)]
mod chunk_column_variant_matrix;
