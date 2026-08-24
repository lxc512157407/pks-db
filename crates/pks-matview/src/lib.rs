//! pks-matview — PKS-DB 物化视图 crate（Plan34 S3-e，feature: mat-view）
//!
//! 内容：materialized_view（视图定义 + ViewType + 管理器 + 测试兼容 free fn）
//! 与 materialized_view_helpers（增量维护 incremental_update）两文件迁入
//! （src/storage/materialized_view*.rs → 本 crate）。根包原位薄 re-export shim
//! 保持全库 `crate::storage::materialized_view*` 引用零改动。
//!
//! observer 依赖复用 pks-approx 的 `TableChangeNotifier` 窄 trait
//! （register + unregister 两面），根包 impl 到 ObserverSystem。

pub mod materialized_view;
pub mod materialized_view_helpers;
