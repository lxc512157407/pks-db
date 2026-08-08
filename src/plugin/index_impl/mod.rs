//! 索引插件实现
//!
//! 提供各种索引类型的插件实现：
//! - R-Tree：空间索引（Point/Rect）

#[cfg(feature = "spatial")]
pub mod rtree;

#[cfg(feature = "spatial")]
pub use rtree::RTreeIndexPlugin;
