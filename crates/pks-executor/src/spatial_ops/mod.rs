//! 空间索引操作模块
//!
//! 职责：
//! 1. 构建 R-Tree 索引（从 TypedColumn::Point/Rect 批量打包）
//! 2. 空间窗口查询（MBR 相交）
//! 3. 空间 KNN（最近邻）
//! 4. 持久化/加载索引（.pksr 格式）
//!
//! 对应 DSQP 操作：SpatialBuildIndex / SpatialSearch / SpatialKnn / SpatialPersist

mod ops;

pub(crate) use ops::{
    execute_spatial_build_index, execute_spatial_knn, execute_spatial_search,
};
pub(crate) use ops_persist::execute_spatial_persist;

mod ops_persist;

#[cfg(test)]
mod ops_tests;
