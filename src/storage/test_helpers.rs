//! 存储层测试公共辅助函数。
//!
//! 从 50+ 个 round*_boundary_tests.rs 文件中提取的重复 `setup_test_engine`。
//! 每个文件原本各自定义一份完全相同的函数，现统一引用此模块。
//!
//! 使用方式（在测试文件中）：
//! ```rust,ignore
//! use crate::storage::test_helpers::setup_test_engine;
//! ```

use crate::storage::bitcask::engine::PksEngine;

/// 创建一个内存引擎并预创建 "test_ns" 命名空间，供边界值测试使用。
pub fn setup_test_engine() -> PksEngine {
    let engine = PksEngine::open_memory().expect("open_memory 应成功");
    engine
        .create_namespace("test_ns")
        .expect("create_namespace test_ns 应成功");
    engine
}
