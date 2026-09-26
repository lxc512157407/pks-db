use super::op::{MAX_FILTER_DEPTH, MAX_TOTAL_CONDITIONS};
use serde_json::Value;

use super::op::FilterOp;


// ===== 模块拆分（2026-09-26，自原 901 行单文件按算子族拆出）=====
// 入口（parse_filter/parse_filter_depth）
mod entry;
// 逻辑算子（and/or/not/eq_null 检测）
mod logical;
// 空间算子（bbox/near/between）
mod spatial;
// 数值算子（$gt/$gte/$lt/$lte + between 合并）
mod numeric;
// 对象算子分发（$eq/$ne/$in/$nin 等 + build_simple_op）
mod object_ops;

pub use entry::*;
pub(crate) use logical::*;
pub(crate) use numeric::*;
pub(crate) use object_ops::*;
pub(crate) use spatial::*;

#[cfg(test)]
mod tests;
