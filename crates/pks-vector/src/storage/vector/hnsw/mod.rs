//! HNSW (Hierarchical Navigable Small World) 向量索引核心
//!
//! 实现成熟度: [Full]
//!
//! 用于 AI Agent 的语义搜索和相似度检索。纯 Rust 自研实现。
//!
//! 核心算法（参考 Malkov & Yashunin, TPAMI 2018）：
//! - 多层图结构，上层稀疏下层密集
//! - 插入时从顶层逐层向下找最近邻，每层贪心搜索
//! - 查询时同理，从入口点逐层下降，底层做 beam search
//! - Heuristic neighbor selection（Algorithm 4）提升多样性
//!
//! 模块拆分：
//! - `types`: 核心类型定义（HnswNode, HnswConfig, HnswIndex 等）
//! - `insert`: 向量插入、删除、快照
//! - `search`: 标准搜索和 FAVOR 过滤搜索
//! - `search_budget`: 预算控制搜索（OPT-6，嵌入式 CPU 限制）
//! - `search_adaptive`: DABS 距离自适应束搜索
//! - `search_navi`: NaviX 自适应过滤搜索
//! - `search_mips`: Norm-Adaptive MIPS 搜索
//! - `search_leann`: LEANN 低存储搜索
//! - `search_shg`: SHG 快捷导航搜索
//! - `pq`: PQ 压缩（编码、距离、rerank 搜索）
//! - `merge`: 索引合并
//! - `optimize`: FastHNSW 和 Revisiting PG 优化

mod insert;
mod merge;
mod optimize;
mod pq;
mod search;
mod search_adaptive;
mod search_adaptive_helpers;
mod search_budget;
mod search_leann;
mod search_mips;
mod search_navi;
mod search_shg;
mod types;

// 重导出所有公开类型
pub use search_budget::SearchBudget;
pub(crate) use types::NodeId;
pub use types::{HnswConfig, HnswIndex, VectorId};
pub use types::{EF_SEARCH_RUNTIME, effective_ef_search};
// 铁律 17 §4：暴露统计结构给集成测试，与 HnswConfig 同级（不污染 rustdoc）
#[doc(hidden)]
pub use types::{FastHnswStats, RevisitingPgStats};
