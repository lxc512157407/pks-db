//! 实现成熟度: [Partial]
// pub(crate): search_ops.rs 等同 crate 内模块需访问 QueryFeedback
pub(crate) mod inference;
/// TranSQL+ 推理引擎的无副作用纯函数辅助集合（相似度、打分、投票、参数构造）。
mod inference_helpers;
/// TranSQL+ — 数据库内推理引擎 (SIGMOD 2025 + Google Proxy Model SIGMOD 2026)
///
/// 核心思想：
/// 将轻量级推理模型（分类、排序、相似度判断）编译为数据库操作，
/// 在查询执行过程中直接运行推理，无需外部 AI 服务调用。
///
/// PKS-DB 的适配：
/// - 不是"LLM 编译为 SQL"（那是传统数据库的事）
/// - 而是"轻量模型编译为 DSQP 操作"
/// - 在向量搜索 pipeline 中嵌入小型推理步骤
///
/// v2 增强（借鉴 Google SIGMOD 2026 Proxy Model）：
/// - QueryClassifier 从硬编码规则 → 在线学习的线性分类器
/// - ResultReranker 支持在线梯度下降优化权重
/// - 分类器随查询历史自动进化，越用越准
///
/// 实现的推理类型：
/// 1. QueryClassifier — 在线学习查询意图分类（精确/模糊/探索）
/// 2. ResultReranker — 学习型搜索结果重排序（权重可在线优化）
/// 3. SimilarityJudge — 相似度判断（高于阈值才返回）
/// 4. EnsembleVoter — 多引擎结果集成投票
///
/// 优势：
/// - 纯 Rust 实现，零外部依赖，嵌入式友好
/// - 推理延迟 < 1ms（轻量模型）
/// - 在线学习，无需离线训练
/// - 与 DSQP 无缝集成
#[doc(hidden)]
pub mod intent;
mod rl_tuning;

// 重新导出所有公开类型，确保外部代码不受影响
pub use inference::{QueryFeedback, TransqlEngine};
pub use intent::{
    QueryFeatures, QueryIntent, RerankFeatures, SearchIntentParams, TransqlConfig, TransqlStats,
};
