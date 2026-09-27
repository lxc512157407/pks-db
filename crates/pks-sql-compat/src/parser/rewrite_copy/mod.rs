//! COPY 方言改写域（rewrite_copy.rs 目录化 1:1 下沉）。

//! COPY TO/FROM 方言改写（自 parser.rs 1:1 下沉）。

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use super::rewrite_files::{percent_encode, split_top_level_args};
use super::rewrite_partition::{matching_paren, split_top_level_commas};

mod copy_from;
mod copy_to;

pub use copy_from::*;
pub use copy_to::*;
