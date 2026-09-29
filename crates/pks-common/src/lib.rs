//! pks-common — PKS-DB 契约与公共原语（Plan34 S1-3 首个成员 crate）
//!
//! 定位（见 docs/plans/plan34-workspace-crate-split.md §6）：
//! - 仅存全库**契约级**类型：error 核心（本文件首批居民），
//!   后续分批迁入 entity / codec / 线上值类型（CompactValue/Row/SagaStep/WalEntry/
//!   DistanceMetric/AckLevel）/ lock_util / i18n。
//! - 铁律：**不依赖任何 pks-* 业务 crate**；本 crate 必须保持近乎零依赖，
//!   它是整个依赖图的底座。
//!
//! 迁移历史：
//! - S1-3（2026-08-23）：`src/error.rs` → 本 crate `error` 模块。
//!   根包 `src/lib.rs` 以 `pub use pks_common::error;` 模块别名保持
//!   全库 `crate::error::` 引用零改动（Plan34 别名迁移技巧首个全链路验证）。

pub mod arch;
pub mod audit_config;
pub mod change_event;
pub mod binary_codec;
pub mod backend_utils;
pub mod columnar_types;
pub mod decimal;
pub mod column_value;
pub mod entity;
pub mod error;
pub mod pipeline_types;
pub mod protocol_types;
pub mod pks_codec;
pub mod principal;
pub mod io_util;
pub mod i18n;
pub mod lock_util;
pub mod saga_types;
pub mod storage_backend;
pub mod storage_config;
pub mod transaction;
pub mod principal_ctx;
pub mod types;
pub mod value;
#[path = "value_impl.rs"]
mod value_impl;
pub mod wal;

pub use error::{PksError, PksResult};
