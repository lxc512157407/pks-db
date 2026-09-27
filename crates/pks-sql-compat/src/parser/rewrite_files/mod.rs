//! 文件读取改写域（rewrite_files.rs 目录化 1:1 下沉）。

//! 文件读取与 FROM 改写组（自 parser.rs 1:1 下沉）。

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use super::rewrite_partition::{matching_paren, split_top_level_commas};

mod from_file;
mod read_csv;

pub use from_file::*;
pub use read_csv::*;
pub(crate) use from_file::{binary_op_chain_len, named_option_pair, percent_encode, split_top_level_args};
