//! ID-ML-KEM 学术跟踪占位 —— **禁止实现**（Plan 17 §S17.6）
//!
//! SM9 的 PQC 接班人：基于格的身份基 KEM（arXiv:2602.04238，2026 论文）。
//! SM9 本质是配对 IBE（主密钥 + 身份派生公钥），配对运算的 PQC 替代品
//! 目前无成熟方案；ID-ML-KEM 理论上提供"身份基 + 抗量子"双重能力。
//!
//! **合规纪律（Plan 17 §3.6，不可妥协）**：
//! - 2028 年前只做学术跟踪（`docs/pqc-tracking/id-ml-kem.md` 评估报告），
//!   **禁止实现任何生产代码**——国密 PQC 国标（NGCC）发布前自研即违规
//! - 本文件是 Plan 17 §S17.6 验收条款要求的唯一代码占位

/// 占位函数：ID-ML-KEM 评估在 `docs/pqc-tracking/id-ml-kem.md` 进行，
/// 本 crate 在国标发布前不承载任何 ID-ML-KEM 实现。
///
/// # Panics
///
/// 恒定 panic——调用即表示违反 Plan 17 §3.6 纪律（误用了此占位）。
#[allow(dead_code)]
#[deprecated(
    since = "0.1.0",
    note = "ID-ML-KEM is tracking-only until NGCC standard lands; see Plan 17 S17.6"
)]
pub fn id_ml_kem_tracking_placeholder() -> ! {
    todo!("ID-ML-KEM tracking, see Plan 17 S17.6 — production code is forbidden before NGCC standard")
}
