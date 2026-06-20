//! 查询意图占位结构。
//!
//! 用于后续可解释 AI / 审计链路承载请求意图，Plan 5 不实现具体推断逻辑。

/// 查询意图元信息。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueryIntent {
    /// 意图标签；空字符串表示尚未分类。
    pub label: String,
}
