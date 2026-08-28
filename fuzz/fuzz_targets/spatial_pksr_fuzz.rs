//! Fuzz target: spatial R树索引持久化加载
//!
//! `.pksr` 文件加载（magic + version + postcard 快照）。
//! 磁盘损坏场景：畸形文件必须结构化 Err，不得 panic / OOM。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run spatial_pksr_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_spatial::rtree::types::RTreeIndex;

fuzz_target!(|data: &[u8]| {
    if data.len() > 1 << 20 {
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir 创建失败");
    let path = dir.path().join("fuzz.pksr");
    if std::fs::write(&path, data).is_err() {
        return;
    }
    let _ = RTreeIndex::load_from_path(&path);
});
