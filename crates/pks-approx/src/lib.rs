//! pks-approx — PKS-DB 近似查询 crate（Plan34 S3-d，feature: approx-query）
//!
//! 内容：approximate_query（采样聚合 + HyperLogLog）与 approx_query_cache
//! （查询指纹 + 二进制缓存 + 语义近似匹配）两模块整域迁入
//! （src/storage/{approximate_query,approx_query_cache} → 本 crate）。
//! 根包原位薄 re-export shim 保持全库 `crate::storage::approx*::` 引用零改动。
//!
//! observer 依赖经 `TableChangeNotifier` 窄 trait 反转（定义在本 crate，
//! 根包 impl 到 ObserverSystem），本 crate 零业务域依赖。

pub mod approx_query_cache;
pub mod approximate_query;
