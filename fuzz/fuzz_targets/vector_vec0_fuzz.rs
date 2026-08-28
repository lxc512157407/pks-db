//! Fuzz target: pks-vector VEC0 向量文件解码
//!
//! 覆盖磁盘损坏场景：`load_vectors` / `load_vectors_with_config` 读
//! VEC0 格式文件（magic/version/dim/metric/count + 行数据）。
//! 畸形文件必须返回 Err，不得 panic / OOM（count 来自不可信头，
//! 若无界分配会在畸形头下 OOM）。
//!
//! 实现注：load* 接口吃文件路径，harness 用 tempfile 落盘 fuzz 字节再读。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run vector_vec0_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_vector::hnsw_persist::{load_vectors, load_vectors_with_config};

fuzz_target!(|data: &[u8]| {
    // 上限：畸形头可能声明超长 count；load 内部应拒绝。这里限制输入体积，
    // 防止 harness 自身把资源耗在写盘上（OOM 检测依赖被测端的分配守卫）。
    if data.len() > 1 << 20 {
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir 创建失败");
    let path = dir.path().join("fuzz.vec0");

    if std::fs::write(&path, data).is_err() {
        return;
    }
    // 两个入口都要验证（version 分支不同：basic / config）
    let _ = load_vectors(&path);
    let _ = load_vectors_with_config(&path);
});
