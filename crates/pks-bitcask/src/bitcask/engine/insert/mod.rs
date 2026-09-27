//! 写入域（insert.rs 目录化 1:1 下沉）。

use super::error::{EngineError, EngineResult};
use super::namespace::NamespaceRuntime;
use crate::bitcask::format;
use crate::bitcask::index::{ReplaceResult, thread_shard_index};
use std::sync::atomic::Ordering;

mod many;
mod single;

#[cfg(test)]
mod engine_insert_deep_tests;
