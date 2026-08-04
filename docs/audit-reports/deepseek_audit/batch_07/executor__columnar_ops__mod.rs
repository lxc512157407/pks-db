//! 列存模块 - 负责列存表的创建、插入、扫描
//!
//! 职责：
//! 1. 创建列存表（定义 Schema）
//! 2. 插入列存数据
//! 3. 列存扫描（按列查询）
//! 4. 列存聚合与过滤
//!
//! 设计思想：
//! - 列存适合 OLAP 场景（大量数据聚合分析）
//! - PAX 格式：行组内列存储，兼顾 OLTP 和 OLAP

// 铁律 16/17：columnar_join 的集成测试位于 tests/columnar_join_tests.rs，
// 必须以 pub mod 暴露给外部 crate 才能被集成测试访问（函数本身保持 #[allow(dead_code)]）
pub mod columnar_join;
mod columnar_read;
mod columnar_write;
