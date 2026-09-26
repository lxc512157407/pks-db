//! 文件解析模块（Phase 2-1）
//!
//! 统一入口：把文件读成 `Vec<RecordBatch>`，供 `/api/import/*` 和映射引擎消费。
//! 当前支持：
//!   - CSV / Parquet / JSON（ndjson）→ DataFusion 内置 reader
//!   - Excel（.xlsx）→ calamine 读取，转为 Arrow RecordBatch（需 excel-import feature）
//!
//! 设计原则：
//!   - 不污染 PKS 全局 catalog：读完后自动注销临时表
//!   - 错误类型统一为 `crate::error::PksError`

use crate::datafusion::{PksSessionContext, quote_ident};
use crate::error::{PksError, PksResult};
#[cfg(feature = "excel-import")]
use calamine::Data;
use datafusion::arrow::array::{
    BooleanArray, Float64Array, Int64Array, StringArray, TimestampSecondArray,
};
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef, TimeUnit};
use datafusion::arrow::record_batch::RecordBatch;
use std::sync::Arc;

// ===== 模块拆分（2026-09-26，自原 846 行单文件按层拆出）=====
// 通用读取（df_err/路径校验/read_file）
mod read_general;
// Excel 读取（calamine → Arrow）
mod read_excel;
// 文件预览
mod preview;

pub use preview::*;
pub use read_excel::*;
pub use read_general::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod import_path_guard_tests;
#[cfg(test)]
mod file_reader_r15d_tests;
