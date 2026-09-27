//! pks_provider DML 执行域（dml_impls.rs 目录化 1:1 下沉）。

use super::*;
use datafusion::arrow::datatypes::{Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::Session;
use datafusion::common::{DataFusionError, Result};
use datafusion::logical_expr::dml::InsertOp;
use datafusion::logical_expr::Expr;
use datafusion::physical_plan::ExecutionPlan;
use datafusion::scalar::ScalarValue;
use std::collections::HashMap;
use std::sync::Arc;

mod delete_impl;
mod insert_impl;
mod update_impl;

pub(crate) use delete_impl::*;
pub(crate) use insert_impl::*;
pub(crate) use update_impl::*;
