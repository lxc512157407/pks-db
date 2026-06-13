// ========================================================================
// SelfLearning — 自学习自优化数据库内核（模块入口）
//
// 汇聚 6 篇顶会论文思想，实现嵌入式场景下的数据库自治能力：
//
// 1. ESTune (SIGMOD 2026, OceanBase + 华东师大)
//    贝叶斯不确定性引导早停 — 差参数配置不跑完就淘汰
//
// 2. SEFRQO (SIGMOD 2026, USC + UPenn)
//    自进化查询优化器 — 从执行反馈中学习最优查询策略
//
// 3. NeurDB (CIDR 2025, NUS)
//    漂移检测 + 自动微调 — 监控数据/工作负载变化并触发重训练
//
// 4. λ-Tune (SIGMOD 2025, Cornell)
//    工作负载感知自动调参 — 基于查询模式自动推荐最优参数
//
// 5. Gen-DBA (VLDB 2026 Vision, Purdue)
//    统一学习框架 — 单一模型统一处理多种数据库学习任务
//
// 6. Self-Healing (arXiv 2026)
//    MAML 少样本适应 — 快速适应全新工作负载（5 次迭代收敛）
//
// 设计原则：
// - 纯 Rust，零外部依赖，嵌入式友好
// - 在线学习，越用越准
// - 统一框架，6 个模块协同工作
// ========================================================================

pub mod es_tune;
pub mod query_plan;
pub mod drift;
pub mod workload;
pub mod unified;
pub mod few_shot;
pub mod core;

// ---- 重导出所有公开类型，确保外部代码无需改动 ----

pub use es_tune::{ConfigObservation, ESTuneManager, EarlyStopDecision};
pub use query_plan::QueryPlanLearner;
pub use drift::{DriftAction, DriftDetector, DriftResult, DriftType};
pub use workload::{TuningRecommendation, WorkloadProfile, WorkloadTuner};
pub use unified::{LearningTask, TaskInput, TaskOutput, UnifiedLearner};
pub use few_shot::{FewShotAdapter, WorkloadDescriptor};
pub use core::SelfLearningEngine;
