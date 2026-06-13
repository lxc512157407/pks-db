/// ALT-Index 两层混合学习型索引模块
///
/// 核心架构：
///   上层：学习型索引（分段线性模型，GPL 分割算法）
///   下层：ART（自适应基数树，处理学习误差区域）
/// 模块拆分为：
/// - `types`: 配置、统计和索引结构定义
/// - `ops`: 索引操作（插入、构建、查找等）
/// - `tests`: 单元测试
mod types;
mod ops;

#[cfg(test)]
mod tests;

pub use types::{AltIndexConfig, AltIndexStats};
pub use ops::AltIndex;
