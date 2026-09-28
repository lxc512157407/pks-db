//! PaxTable 列扫描域（scan_impl.rs 目录化 1:1 下沉）。

pub(super) use super::PaxTable;
use super::*;

mod columns_scan;
mod normalize;
mod rows_scan;

pub(crate) use columns_scan::*;
pub(crate) use normalize::*;
pub(crate) use rows_scan::*;
