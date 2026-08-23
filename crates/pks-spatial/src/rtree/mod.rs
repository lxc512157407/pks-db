//! R-Tree 空间索引模块
//!
//! 实现成熟度: [Partial]（P0 MVP：STR 构建 + 只读查询）
//!
//! 为 PKS-DB 补齐空间查询能力，让百万级 Point/Rect 数据支持高效窗口查询、
//! 包含查询、空间 KNN。
//!
//! 核心算法：
//! - STR 批量加载 (Leutenegger 1997)
//! - 窗口查询（DFS + MBR 剪枝）
//! - KNN best-first (Roussopoulos 1995, MINDIST 剪枝)
//!
//! 模块拆分：
//! - `geom`: 几何原语（Mbr + 相交/包含/距离）
//! - `types`: 核心类型（RTreeConfig, RTreeNode, RTreeIndex）
//! - `build_str`: STR 批量加载
//! - `search`: 查询算法（窗口/包含/KNN/半径）
//!
//! 后续阶段（P1+）：
//! - `insert`: R* 动态插入 + Split
//! - `persist`: .pksr 持久化

pub mod build_str;
pub mod geom;
pub mod insert;
pub mod persist;
pub mod search;
pub mod types;

pub use build_str::Item;
pub use geom::Mbr;
pub use types::{Child, Entry, RTreeConfig, RTreeIndex, RTreeNode, RowId, SplitStrategy};
