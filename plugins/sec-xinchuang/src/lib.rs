//! 信创合规增强插件（Plan 14 §S14.7）
//!
//! 本 crate 承载**信创合规增强能力**，作为独立插件 crate 存在：
//! - **hedged nonce**（S14.3）：抗故障注入签名（参考 IETF draft + Ed25519 hedged mode）
//! - **safegcd 模逆**（S14.6）：Bernstein-Yang 2019 算法，比 Fermat 快 4×
//! - **dudect bench**（S14.5）：时序泄露 CI 门禁（|tau| < 0.20）
//! - **openHiTLS KAT 对照**：黄金参考（ISO 19790 Level 2 认证实现）
//!
//! ## 启用方式
//!
//! 在主 crate `Cargo.toml` 启用 feature：
//! ```toml
//! [dependencies]
//! pks-db = { version = "0.6", features = ["sec-xinchuang"] }
//! ```
//!
//! 关闭 feature 时，主 crate 仍可用基础国密能力（SM2/SM3/SM4/SM9），
//! 只是缺少 hedged / safegcd / dudect 的增强。
//!
//! ## 设计参考
//!
//! - [Plan 14 §S14.7](../../plans/plan14.md)
//! - [Plan 18 §18.0.2 三道门禁](../../plans/plan18.md)
//! - [crypto-strategy-2026.md §4.3](../../docs/crypto-strategy-2026.md)

pub mod plugin;

pub use plugin::XinchuangPlugin;

// S14.3 / S14.6 组件落地后取消注释
// pub mod hedged_nonce;
// pub mod safegcd;
