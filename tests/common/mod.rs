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
//! use common::{TestDbBuilder, id_table};
//!
//! #[test]
//! fn test_something() {
//!     let handle = TestDbBuilder::new().with_table(id_table("t")).build();
//!     let table = handle.first_table(); // 唯一后缀实际表名
//!     // handle.db: PksDb 实例，handle 持有期间全局锁被持有
//! }
//! ```
//!
//! ## 定位（TEST_STANDARDS §4.1，2026-09-28 修订）
//!
//! `TestDbBuilder` 是**便利项，不是正确性项**：`build()` 内部同样是 `PksDb::open_memory()`，
//! 换 builder 不减少引擎实例数。顶层 tests/*.rs 每文件独立进程，裸 `open_memory()`
//! 不是缺陷。真正的铁律按**实例量**：单测试目标内逐 case 建引擎超 ~10 次改 `OnceLock`
//! 共享（见 tests/dsqp_meta_fuzz.rs 的 `shared_db`，0xC0000409 先例）。
//! builder 的价值 = DDL admin 接线 + 标准表样板（收敛复制粘贴的本地 helper）。

pub mod builder;

#[allow(unused_imports)]
pub use builder::{TEST_LOCK, TestDbBuilder, TestDbHandle, id_table, namespace_for, unique_table};
