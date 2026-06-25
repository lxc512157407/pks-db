//! Plan 9：测试基础设施
//!
//! 目标：每个测试独立创建 PksDb 临时实例，消除测试间全局状态共享。
//!
//! ## 全局状态约束
//!
//! `ENTITY_GRAPH`、`RELATION_GRAPH`、查询缓存均为进程级全局状态，
//! 无法做到真正的实例隔离。本模块采用两层策略：
//!
//! 1. **序列化**：通过 `TEST_LOCK` 互斥锁序列化所有触及全局注册表的测试，
//!    保证同一时刻只有一个测试在修改全局状态。
//! 2. **命名隔离**：`TestDbBuilder` 为每张表追加唯一后缀（PID + 原子计数器），
//!    避免不同测试因表名重名引发逻辑干扰，即使锁被误用也能兜底。
//!
//! ## 使用方式
//!
//! ```rust,ignore
//! mod common;
//! use common::TestDbBuilder;
//!
//! #[test]
//! fn test_something() {
//!     let (db, _guard) = TestDbBuilder::new().with_users_table().build();
//!     // db: PksDb 实例，_guard: 保持到测试结束的全局锁
//! }
//! ```

pub mod builder;

#[allow(unused_imports)]
pub use builder::{TEST_LOCK, TestDbBuilder, TestDbHandle, namespace_for, unique_table};
