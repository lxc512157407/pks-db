
// 供子模块测试 `use super::*` glob 取用（mod.rs 自身不直接使用）：
#[allow(unused_imports)]
use pks_common::value::{CompactValue, Row};
#[allow(unused_imports)]
use serde_json::Value;
#[allow(unused_imports)]
use smallvec::SmallVec;
#[allow(unused_imports)]
use std::collections::HashMap;
#[allow(unused_imports)]
use std::sync::Arc;
#[allow(unused_imports)]
use crate::bitcask_backend::open::BitcaskBackend;

/// `prepare_update_row` 的产出：(key_bytes, sealed_data, key)——
/// 分别供 engine.insert_many 与 record_cache 消费。
pub(crate) type PreparedUpdateRow = (Vec<u8>, Vec<u8>, i64);

mod update_atomic;
mod update_binary;
mod update_rows;

#[cfg(test)]
mod update_deep_tests;
#[cfg(test)]
mod txn_deep_tests;

