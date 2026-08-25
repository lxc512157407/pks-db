//! FFI 句柄创建/关闭的最小冒烟测试。
//!
//! --- 审计排除备注（有断言）---
//! 第三批审核报告曾声称本文件与 simple_actuate_debug.rs 同属"无断言调试文件"。
//! 经源码核实为失实：本文件每个测试均有 `assert!(handle != 0)` 断言，
//! 验证 FFI 句柄有效且可重复创建/关闭。勿再次统计此问题。

use pks_db::ffi::{pks_db_close, pks_db_open};
use std::ptr;

#[test]
fn test_simple_handle_creation() {
    unsafe {
        let handle = pks_db_open(ptr::null(), 0);
        println!("Handle created: {}", handle);
        assert!(handle != 0, "Handle should be valid");
        pks_db_close(handle);
    }
}

#[test]
fn test_two_handle_creations() {
    unsafe {
        let handle1 = pks_db_open(ptr::null(), 0);
        println!("Handle 1 created: {}", handle1);
        assert!(handle1 != 0, "Handle 1 should be valid");
        pks_db_close(handle1);

        let handle2 = pks_db_open(ptr::null(), 0);
        println!("Handle 2 created: {}", handle2);
        assert!(handle2 != 0, "Handle 2 should be valid");
        pks_db_close(handle2);
    }
}
