//! pax_stream（目录化 1:1 下沉）：流式写 + PXI 索引读取域。

//! plan36 S1a：.pax 流式物化 writer——一次生成终身复用的落盘侧。
//!
//! 与 `flush_table_to_file_with`（全表驻留后一次性落盘）相对，本模块把
//! "攒块→编码压缩→append 文件→即弃"流水化：内存界 = 单块（BLOCK_SIZE 行），
//! 与表规模无关。TPC-H SF=3 lineitem 1.8 亿行物化期内存 MB 级。
//!
//! 值保真度由结构保证：行值进 `PaxTable.buffer`（与 `insert_row`/DSQP 写入
//! 同一 JSON→列存转换路径 `flush_buffer → build_block_from_values`），块由
//! `write_pax_block_with` 写出（与 `save()` 同一编码+压缩出口）——不手工
//! 复刻任何转换逻辑。chunk 表无 persistence，`maybe_rebalance` 首行即返回，
//! 无 evict 空壳风险。
//!
//! 布局与 flush_table_to_file_with 逐字节对齐（header + 字段名表 + 块序列 +
//! 尾部 0x00），产物可被 `load_table_from_file` / `open_path` 直接读取。
//!
//! 旁车索引 `<table>.pax.idx`：
//! - v1：逐块 `[offset u64][row_count u32][key_min i64][key_max i64]`，28B/块
//! - v2（plan44 W1）：基表（同 v1）+ 尾部追加统计节 `PXS1` magic，每块每列
//!   `[null u64][distinct u64]`——供 LazyPaxSource 免解压聚合 null_count，
//!   规划期消除 Q2/Q19 的 15~25ms 统计税。min/max 按列存储但当前不聚合
//!   （plan43 E2 落地时再用）。大 SF 自动落精简档（仅 null/distinct，
//!   块数超阈值切换）。

use std::fs::File;
use std::io::{self, BufWriter, Seek, Write};
use std::path::Path;

use serde_json::Value;

use crate::columnar_store::BLOCK_SIZE;
use crate::pax_backend::pax_table::PaxTable;
use pks_common::entity::EntityDef;

use super::pax_io::{CompressionAlgo, PAX_MAGIC};
use super::pax_io_v5::{write_header_v5, write_pax_block_v5};

pub(crate) const PXI_MAGIC: &[u8; 4] = b"PXI1";
pub(crate) const PXI_VERSION: u32 = 2;
pub(crate) const PAX_HEADER_SIZE: usize = 32;
pub(crate) const PXS_MAGIC: u32 = 0x50585331;

mod finish;
mod idx;
mod writer;

#[cfg(test)]
mod b49_cluster_cap_tests;
#[cfg(test)]
mod pax_stream_r1_tests;
#[cfg(test)]
mod r26_idx_guards_tests;

pub use idx::{IdxColumnStats, read_pax_idx, read_pax_idx_blooms, read_pax_idx_stats};
pub use writer::PaxStreamTableWriter;
