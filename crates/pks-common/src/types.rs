//! 共享值类型（Plan34：线上/跨域契约类型下沉地）
//!
//! 定位：存放被多个未来 crate 共同引用的枚举/结构体（ DistanceMetric、
//! 后续：CompactValue / Row / SagaStep / WalEntry / AckLevel …）。
//! 铁律：本模块只放**纯数据类型**（serde derive 可用），不放任何逻辑。

/// 距离度量类型（自 src/storage/vector/distance 下沉，Plan34 破环#12 批 A）
///
/// 原 storage::vector::distance::DistanceMetric 经原位 re-export 保持
/// 全库 `crate::storage::vector::DistanceMetric` 引用零改动；
/// config 域已改为直引本定义（消除 config→storage 边）。
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum DistanceMetric {
    /// 余弦距离 = 1 - cos(a,b)
    Cosine,
    /// L2 欧几里得距离
    L2,
    /// 内积距离 = -dot(a,b)，适用于已归一化的最大内积搜索
    InnerProduct,
}
