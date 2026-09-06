//! ML-KEM（FIPS 203）封装接入点 —— **未实现**（Plan 17 §S17.3）
//!
//! 目标（PoC 级，2026-Q4 启动前须重新评估）：封装 NIST FIPS 203 ML-KEM-768
//! 为 Rust API，提供 KEM 用于替代 ECDH/SM2 密钥交换。
//!
//! 尺寸契约（FIPS 203，ML-KEM-768 = NIST Level 3）：
//! 公钥 1184 B / 密文 1088 B / 共享密钥 32 B / 私钥 2400 B（需 Zeroize，对齐 Plan 2 S2.15）。
//!
//! 启动前置（Plan 17 §3.3 验收门）：FIPS 203 KAT 全过（NIST CAVP 向量）+
//! 三路径各 ≥3 单测 + 无效密文不 panic + dudect 常量时间抽查（对齐 Plan 14）
//! + Criterion benchmark + pqcrypto C 绑定跨平台评估（x86_64/aarch64/Windows）。
//!
//! **本模块当前为零代码占位**——依赖（pqcrypto / pqc-kyber）在 S17.3 启动时
//! 才引入（Plan 17 §3.2 依赖候选评估表），骨架阶段引依赖违反门禁 C 的
//! "零 PQC 依赖"基线。
