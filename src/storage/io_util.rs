//! Repo 级持久化 IO 工具（Plan34 批 B：已下沉 `pks_common::io_util`）。
//!
//! 此处 re-export 保持全库 `crate::storage::io_util::` 引用零改动。
pub use pks_common::io_util::{
    atomic_tmp_path, pks_atomic_write, pks_atomic_write_stream, pks_sync_append, pks_sync_write,
};
