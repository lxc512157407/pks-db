//! SM2MLKEM768 混合密钥交换接入点 —— **未实现**（Plan 17 §S17.5）
//!
//! 目标（PoC 级，2027-Q2）：实现 IANA codepoint 4590 的 SM2MLKEM768 混合
//! 密钥交换（SM2P256KE1 + ML-KEM-768），满足信创 + 后量子双合规。
//! 这是 Plan 17 唯一具备"事实标准"地位的落地（IANA 已分配）。
//!
//! 语义契约（IETF draft-ietf-tls-hybrid-design §2）：
//! - 混合 KeyShare 顺序：SM2 || ML-KEM-768
//! - 最终共享密钥 = HKDF-SHA256(SM2_shared || ML-KEM_shared)
//! - **AND 安全语义**：任一算法未被攻破即安全——测试须覆盖
//!   "破坏 ML-KEM 部分共享密钥必变；破坏 SM2 部分同理"
//!
//! 边界：TLS 完整集成（rustls / rust-tongsuo）**不在 Plan 17 范围**
//! （Plan 17 §3.5 风险栏）；若 NGCC 国标选定非 ML-KEM-768 组合，本模块
//! 经插件化设计只改内部不动公共 API（铁律 14）。
//!
//! **本模块当前为零代码占位**——依赖 ML-KEM（S17.3）先落地。
