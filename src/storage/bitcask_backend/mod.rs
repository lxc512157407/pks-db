//! Bitcask 存储后端模块
//!
//! 自研 Bitcask 引擎后端，实现 StorageBackend trait
mod backend_impl;
mod delete;
mod get;
mod insert;
mod open;
mod scan;
pub(crate) mod serialize;
mod update;
mod utils;

pub use open::BitcaskBackend;