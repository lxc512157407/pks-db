//! 数学函数 UDF——修复 DataFusion 内置函数的上游缺陷。
//!
//! # round 覆盖（2026-09-08，DuckDB 语料 function/numeric/test_round.test 实锤）
//!
//! DF 54 `round_float` 用 `10f64.powi(decimal_places)` 计算舍入因子：
//! `round(42.12345, 1000)` → factor=inf → `x*inf=inf` → `inf.round()/inf=NaN`
//! （期望=原值 42.12345——scale 超出浮点有效精度时舍位是无操作，
//! DuckDB/PG 同语义）。修复：|decimal_places| > 308 时因子溢出，
//! 浮点输入直接透传原值；其余路径委托 DF 内置 round（decimal/整型
//! 路径不受此缺陷影响）。

mod bin;
pub use bin::*;
mod etag;
pub use etag::*;
mod fn_tail;
pub use fn_tail::*;
mod format;
pub use format::*;
mod hex;
pub use hex::*;
mod r#if;
pub use r#if::*;
mod insert;
pub use insert::*;
mod like_range;
pub use like_range::*;
mod match_against;
pub use match_against::*;
mod pad;
pub use pad::*;
mod repeat;
pub use repeat::*;
mod round;
pub use round::*;
mod spatial;
pub use spatial::*;
mod truncate;
pub use truncate::*;
mod unhex;
pub use unhex::*;
mod locate;
pub use locate::*;
mod lock_functions;
pub use lock_functions::*;
mod mod_op;
pub use mod_op::*;
mod plan62_fn_batch;
pub use plan62_fn_batch::*;
mod duckdb_fn_batch4;
pub use duckdb_fn_batch4::*;
mod enum_functions;
pub use enum_functions::*;
mod xml_functions;
pub use xml_functions::*;
mod pg_input_functions;
pub use pg_input_functions::*;
mod pg_time_fns;
mod strict_double;
pub use pg_time_fns::*;
pub use strict_double::*;
mod boolean_functions;
pub use boolean_functions::*;
mod range_constructors;
mod geometry;
#[cfg(feature = "datafusion-integration")]
pub use geometry::*;
pub use range_constructors::*;
