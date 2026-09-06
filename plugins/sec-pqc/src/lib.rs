//! 后量子密码学（PQC）插件骨架（Plan 17 §S17.2）
//!
//! 本 crate 是 PKS-DB 的 **PQC 前瞻布局接入点**，作为独立插件 crate 存在：
//! - **ML-KEM**（FIPS 203，原 Kyber）——密钥封装，替代 ECDH/SM2 密钥交换的候选（S17.3，未实现）
//! - **ML-DSA**（FIPS 204，原 Dilithium）——后量子数字签名（S17.4，未实现）
//! - **SM2MLKEM768**（IANA codepoint 4590）——国密 + 后量子混合密钥交换（S17.5，未实现）
//! - **ID-ML-KEM**——SM9 的 PQC 接班人学术跟踪（S17.6，仅占位不实现）
//!
//! ## 启用方式
//!
//! 主 crate `sec-pqc` feature（**不进 default**，普通用户零编译成本）：
//! ```toml
//! [features]
//! sec-pqc = []   # 空标记 feature——见下方循环依赖说明
//! ```
//!
//! ## 循环依赖约束（对齐 sec-xinchuang 先例）
//!
//! 主 crate 与插件 crate 互不声明依赖：插件 `pks-db = { path = "../.." }`
//! 单向依赖主 crate 的 Plugin trait 面（`pks_db::plugin::registry` +
//! `pks_db::plugin::security`）；主 crate 的 `sec-pqc` feature 仅作能力
//! 标记位（空 feature），PQC 原语始终编译在本插件 crate 内，经
//! `cargo build --manifest-path plugins/sec-pqc/Cargo.toml` 独立构建。
//!
//! ## 合规纪律（Plan 17 §3.6 / §8.2，不可妥协）
//!
//! - **禁止在国密 PQC 国标（NGCC，预计 2027-2028）发布前实现"国密 PQC"生产代码**
//! - NIST FIPS 203/204 的 PoC 按 Plan 17 时间线（S17.3 = 2026-Q4 起）推进，
//!   启动前须重新评估：标准稳定性 / pqcargo 库 audit / 主线资源窗口
//! - **禁止宣称"PKS-DB 已支持后量子密码学"**——本骨架只是接入点
//!
//! ## 设计参考
//!
//! - [Plan 17](../../plans/plan17.md)（本 Plan 唯一事实源）
//! - [Plan 18 §18.1.1 命名规范](../../plans/plan18.md)：`security:pks.pqc`
//! - `docs/pqc-tracking/`：标准跟踪动态情报（S17.1）

pub mod id_ml_kem;
pub mod ml_dsa;
pub mod ml_kem;
pub mod plugin;
pub mod sm2mlkem768;

pub use plugin::PqcPlugin;
