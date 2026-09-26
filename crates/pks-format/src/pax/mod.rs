//! PAX 文件解析器（锚点①③④⑤⑦ + 错误路径全覆盖）
//!
//! 公共 API：
//! - `PaxFile::parse` — 解析 .pax 文件
//! - `Block::parse` — 解析单个块（CRC 校验）
//! - `ColumnFrame::parse` — 解析列帧（含所有 enc 解码）
//! - `visible_rows` — 三层删除合并

use crate::{
    constants::*,
    error::*,
    BitReader,
};

/// .pax 文件解析入口
pub struct PaxFile<'a> {
    pub header: FileHeader,
    pub column_names: Vec<String>,
    pub blocks_data: &'a [u8], // 块帧序列
}

// ===== 模块拆分（2026-09-26，自原 1022 行单文件按层拆出）=====
// 文件头：FileHeader + check_pairing + phys_width
mod header;
// 块：Block（内存视图）
mod block;
// 列帧结构：ColumnFrame/DecodedColumn/Ivf/ListValue/StructValue + parse 入口
mod frame;
// 解码族：fixed/var/forbp
mod decode_basic;
// 解码族：dict/float_xor/fsst
mod decode_compact;
// 解码族：vector/nested
mod decode_complex;

pub use block::*;
pub use frame::*;
pub use header::*;
pub(crate) use decode_basic::*;
pub(crate) use decode_compact::*;
pub(crate) use decode_complex::*;
